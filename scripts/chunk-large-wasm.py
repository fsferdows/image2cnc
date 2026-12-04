#!/usr/bin/env python3
"""Split oversized WASM bundles in dist/web so every asset fits Cloudflare Pages' 25 MiB cap."""

from __future__ import annotations

import html
import json
import re
import sys
from pathlib import Path

CHUNK_SIZE = 20 * 1024 * 1024  # 20 MiB (< Cloudflare Pages 25 MiB limit)


def build_loader_script(manifests: list[dict[str, object]]) -> str:
    payload = json.dumps(manifests, separators=(",", ":"))
    return f"""<script>
(function () {{
  const TARGETS = {payload};
  const byName = new Map(TARGETS.map((m) => [m.name, m]));
  const origFetch = window.fetch.bind(window);

  function resolveUrl(input) {{
    if (typeof input === "string") return input;
    if (input instanceof URL) return input.href;
    if (input && typeof input.url === "string") return input.url;
    return "";
  }}

  function matchManifest(url) {{
    if (!url) return null;
    const clean = url.split("?")[0].split("#")[0];
    const base = clean.substring(clean.lastIndexOf("/") + 1);
    return byName.get(base) || null;
  }}

  function updateProgress(loadedBytes, totalBytes, label) {{
    const statusEl = document.getElementById("vectorcraft_loading_status");
    const barEl = document.getElementById("vectorcraft_loading_bar");
    const pctEl = document.getElementById("vectorcraft_loading_pct");
    if (statusEl && label) statusEl.textContent = label;
    if (barEl && totalBytes > 0) {{
      const pct = Math.min(100, Math.max(0, Math.round((loadedBytes / totalBytes) * 100)));
      barEl.classList.add("determinate");
      barEl.style.width = pct + "%";
      if (pctEl) {{
        const doneMb = (loadedBytes / (1024 * 1024)).toFixed(1);
        const totalMb = (totalBytes / (1024 * 1024)).toFixed(1);
        pctEl.textContent = doneMb + " / " + totalMb + " MB (" + pct + "%)";
      }}
    }}
  }}

  async function fetchChunkedWasm(manifest, rawUrl) {{
    const clean = rawUrl.split("?")[0].split("#")[0];
    const prefix = clean.includes("/") ? clean.substring(0, clean.lastIndexOf("/") + 1) : "./";
    const chunkFetches = manifest.parts.map((part) => origFetch(prefix + part));
    const totalBytes = manifest.totalBytes || 0;
    let loadedBytes = 0;
    let lastUiBytes = 0;
    updateProgress(0, totalBytes, "Downloading Image2cnc engine…");

    const stream = new ReadableStream({{
      async start(controller) {{
        try {{
          for (const resPromise of chunkFetches) {{
            const res = await resPromise;
            if (!res.ok) {{
              throw new Error("HTTP " + res.status + " fetching " + res.url);
            }}
            const reader = res.body.getReader();
            while (true) {{
              const step = await reader.read();
              if (step.done) break;
              loadedBytes += step.value.byteLength;
              if (loadedBytes - lastUiBytes >= 131072 || loadedBytes >= totalBytes) {{
                lastUiBytes = loadedBytes;
                updateProgress(loadedBytes, totalBytes, "Downloading Image2cnc engine…");
              }}
              controller.enqueue(step.value);
            }}
          }}
          updateProgress(totalBytes, totalBytes, "Starting Image2cnc workspace…");
          controller.close();
        }} catch (err) {{
          updateProgress(loadedBytes, totalBytes, "Failed to download Image2cnc engine: " + (err && err.message ? err.message : err));
          controller.error(err);
        }}
      }},
    }});

    return new Response(stream, {{
      status: 200,
      statusText: "OK",
      headers: {{
        "Content-Type": "application/wasm",
      }},
    }});
  }}

  window.fetch = function (input, init) {{
    const url = resolveUrl(input);
    const manifest = matchManifest(url);
    if (manifest) {{
      return fetchChunkedWasm(manifest, url);
    }}
    return origFetch(input, init);
  }};
}})();
</script>"""


def split_file(wasm_path: Path) -> dict[str, object]:
    total = wasm_path.stat().st_size
    parts: list[str] = []
    stem = wasm_path.stem
    with wasm_path.open("rb") as src:
        idx = 0
        while True:
            buf = src.read(CHUNK_SIZE)
            if not buf:
                break
            # End chunks with .wasm so Cloudflare Pages applies Content-Type: application/wasm
            # and automatic Brotli compression from _headers.
            part_name = f"{stem}.part{idx:02d}.wasm"
            (wasm_path.parent / part_name).write_bytes(buf)
            parts.append(part_name)
            idx += 1
    wasm_path.unlink()
    return {
        "name": wasm_path.name,
        "parts": parts,
        "totalBytes": total,
    }


def patch_index_html(index_path: Path, manifests: list[dict[str, object]]) -> None:
    content = index_path.read_text(encoding="utf-8")
    target_names = {str(m["name"]) for m in manifests}

    # Remove <link rel="preload" ... href="...<deleted.wasm>" ...> regardless of attribute order.
    def strip_preload(match: re.Match[str]) -> str:
        tag = match.group(0)
        if re.search(r'\brel=["\']preload["\']', tag, re.IGNORECASE) and any(
            name in tag or html.escape(name) in tag for name in target_names
        ):
            return ""
        return tag

    content = re.sub(r"<link\b[^>]*>\s*", strip_preload, content, flags=re.IGNORECASE)

    loader = build_loader_script(manifests)
    if "<head>" in content:
        content = content.replace("<head>", f"<head>\n  {loader}", 1)
    elif "<head " in content:
        content = re.sub(r"(<head\b[^>]*>)", rf"\1\n  {loader}", content, count=1)
    else:
        content = loader + "\n" + content

    index_path.write_text(content, encoding="utf-8")


def main() -> int:
    web_dir = Path(sys.argv[1] if len(sys.argv) > 1 else "dist/web")
    index_path = web_dir / "index.html"
    if not index_path.is_file():
        print(f"error: {index_path} not found", file=sys.stderr)
        return 1

    oversized = sorted(
        p
        for p in web_dir.glob("*.wasm")
        if p.is_file() and ".part" not in p.name and p.stat().st_size > CHUNK_SIZE
    )
    if not oversized:
        print("All WASM files are <= 20 MiB; no chunking needed.")
        return 0

    manifests: list[dict[str, object]] = []
    for wasm_path in oversized:
        orig_mb = wasm_path.stat().st_size / (1024 * 1024)
        manifest = split_file(wasm_path)
        print(
            f"Split {wasm_path.name} ({orig_mb:.1f} MiB) into {len(manifest['parts'])} chunks"
        )
        manifests.append(manifest)

    patch_index_html(index_path, manifests)
    print(f"Updated {index_path} with streaming chunk loader.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
