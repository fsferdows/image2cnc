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
  let loadedBytes = 0;
  const totalBytes = TARGETS.reduce((acc, m) => acc + m.totalBytes, 0);

  function updateProgress(bytes) {{
    loadedBytes += bytes;
    const el = document.getElementById("vectorcraft_loading");
    if (!el || totalBytes <= 0) return;
    const loadedMb = (loadedBytes / (1024 * 1024)).toFixed(1);
    const totalMb = (totalBytes / (1024 * 1024)).toFixed(1);
    el.textContent = "Loading Image2cnc\\u2026 " + loadedMb + " / " + totalMb + " MB";
  }}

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

  async function fetchChunkedWasm(manifest, rawUrl) {{
    const clean = rawUrl.split("?")[0].split("#")[0];
    const prefix = clean.includes("/") ? clean.substring(0, clean.lastIndexOf("/") + 1) : "./";
    const chunkFetches = manifest.parts.map((part) => origFetch(prefix + part));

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
              updateProgress(step.value.byteLength);
              controller.enqueue(step.value);
            }}
          }}
          controller.close();
        }} catch (err) {{
          controller.error(err);
        }}
      }},
    }});

    return new Response(stream, {{
      status: 200,
      statusText: "OK",
      headers: {{
        "Content-Type": "application/wasm",
        "Content-Length": String(manifest.totalBytes),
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
    with wasm_path.open("rb") as src:
        idx = 0
        while True:
            buf = src.read(CHUNK_SIZE)
            if not buf:
                break
            part_name = f"{wasm_path.name}.part{idx:02d}"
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
        p for p in web_dir.glob("*.wasm") if p.is_file() and p.stat().st_size > CHUNK_SIZE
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
