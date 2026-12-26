// Shared helpers for Cloudflare Pages Functions under /functions/api/cnc/*.
// Prefixed with `_` so Cloudflare Pages does not expose this module as an HTTP route.

const MAX_BASE64_BYTES = 10 * 1024 * 1024;
const ALLOWED_MIMES = new Set(["image/png", "image/jpeg", "image/webp"]);
const DEFAULT_GEMINI_MODEL = "gemini-2.5-flash-image";
const FALLBACK_GEMINI_MODEL = "gemini-2.0-flash-exp-image-generation";

const PROMPTS = {
  lineart: [
    "Convert the primary foreground carved workpiece or relief design in this photograph into a flat, orthographic, pure black (#000000) on pure white (#FFFFFF) 2D CAD technical lineart drawing ready for CNC routing.",
    "STRICT REQUIREMENTS:",
    "- Remove ALL background room elements (walls, floors, furniture, hands, watermarks, logos, shadows, and ambient lighting gradients).",
    "- Remove ALL door hardware (handles, locks, hinges, screws, keyholes) unless strictly part of a geometric motif.",
    "- Eliminate ALL natural wood grain, noise, surface scratches, and shading/halftone gradients completely.",
    "- Straighten perspective distortion so rectangular frames and slats are parallel and orthographic.",
    "- Output crisp, closed, uniform-weight black line contours and carved groove lines on solid pure white (#FFFFFF) with zero gray anti-aliasing haze.",
  ].join("\n"),
  isolate: [
    "Isolate ONLY the main foreground wooden door, panel, or carved workpiece from this photograph and place it centered on a pure solid white (#FFFFFF) background.",
    "STRICT REQUIREMENTS:",
    "- Completely remove room walls, floors, furniture, background clutter, corner watermarks, and hardware (handles/locks/hinges).",
    "- Rectify minor perspective tilt so outer vertical and horizontal frame borders align squarely.",
    "- Keep all carved geometry intact without cropping any decorative border.",
  ].join("\n"),
};

export function corsHeaders() {
  return {
    "Access-Control-Allow-Origin": "*",
    "Access-Control-Allow-Methods": "GET, POST, OPTIONS",
    "Access-Control-Allow-Headers": "Content-Type, X-Api-Key",
    "Cache-Control": "no-store",
  };
}

export function jsonResponse(body, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      ...corsHeaders(),
    },
  });
}

export function onOptions() {
  return new Response(null, { status: 204, headers: corsHeaders() });
}

export function arrayBufferToBase64(buffer) {
  const bytes = new Uint8Array(buffer);
  const chunk = 0x4000;
  const parts = [];
  for (let i = 0; i < bytes.length; i += chunk) {
    parts.push(String.fromCharCode(...bytes.subarray(i, i + chunk)));
  }
  return btoa(parts.join(""));
}

async function fetchWithTimeout(url, init, timeoutMs = 26000) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    return await fetch(url, { ...init, signal: controller.signal });
  } finally {
    clearTimeout(timer);
  }
}

async function callGeminiModel({ apiKey, model, imageBase64, mimeType, task }) {
  const url = `https://generativelanguage.googleapis.com/v1beta/models/${encodeURIComponent(model)}:generateContent?key=${encodeURIComponent(apiKey)}`;
  const prompt = PROMPTS[task] || PROMPTS.lineart;
  const payload = {
    contents: [
      {
        parts: [
          { text: prompt },
          { inline_data: { mime_type: mimeType, data: imageBase64 } },
        ],
      },
    ],
    generationConfig: {
      responseModalities: ["IMAGE", "TEXT"],
    },
  };
  const resp = await fetchWithTimeout(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
  return resp;
}

async function runGemini({ apiKey, model, imageBase64, mimeType, task }) {
  const chosen = model || DEFAULT_GEMINI_MODEL;
  let resp = await callGeminiModel({ apiKey, model: chosen, imageBase64, mimeType, task });
  if (resp.status === 404 && !model && chosen !== FALLBACK_GEMINI_MODEL) {
    resp = await callGeminiModel({ apiKey, model: FALLBACK_GEMINI_MODEL, imageBase64, mimeType, task });
  }
  if (!resp.ok) {
    const errText = await resp.text().catch(() => "");
    throw new Error(`Gemini HTTP ${resp.status}: ${errText.slice(0, 240)}`);
  }
  const data = await resp.json();
  const parts = data?.candidates?.[0]?.content?.parts || [];
  for (const part of parts) {
    const inline = part?.inlineData || part?.inline_data;
    if (inline?.data) {
      return {
        imageBase64: inline.data,
        mimeType: inline.mimeType || inline.mime_type || "image/png",
        provider: "gemini",
      };
    }
  }
  throw new Error("Gemini response did not include an output image");
}

async function runReplicate({ token, target, imageBase64, mimeType, task }) {
  const dataUrl = `data:${mimeType};base64,${imageBase64}`;
  const input =
    task === "isolate"
      ? { image: dataUrl }
      : {
          image: dataUrl,
          prompt: PROMPTS.lineart,
        };
  const endpoint = target.includes("/") && !target.includes(":")
    ? `https://api.replicate.com/v1/models/${target}/predictions`
    : "https://api.replicate.com/v1/predictions";
  const body = target.includes("/") && !target.includes(":") ? { input } : { version: target, input };
  const start = await fetchWithTimeout(endpoint, {
    method: "POST",
    headers: {
      Authorization: `Bearer ${token}`,
      "Content-Type": "application/json",
      Prefer: "wait=22",
    },
    body: JSON.stringify(body),
  });
  if (!start.ok) {
    const text = await start.text().catch(() => "");
    throw new Error(`Replicate HTTP ${start.status}: ${text.slice(0, 240)}`);
  }
  let prediction = await start.json();
  const startedAt = Date.now();
  while (
    (prediction.status === "starting" || prediction.status === "processing") &&
    Date.now() - startedAt < 24000 &&
    prediction?.urls?.get
  ) {
    await new Promise((r) => setTimeout(r, 900));
    const poll = await fetchWithTimeout(prediction.urls.get, {
      headers: { Authorization: `Bearer ${token}` },
    });
    if (!poll.ok) break;
    prediction = await poll.json();
  }
  if (prediction.status !== "succeeded" || !prediction.output) {
    throw new Error(`Replicate status: ${prediction.status || "unknown"}`);
  }
  const outUrl = Array.isArray(prediction.output) ? prediction.output[0] : prediction.output;
  if (typeof outUrl !== "string") {
    throw new Error("Replicate output URL missing");
  }
  const imgResp = await fetchWithTimeout(outUrl, { method: "GET" }, 15000);
  if (!imgResp.ok) {
    throw new Error(`Replicate image fetch HTTP ${imgResp.status}`);
  }
  const outMime = imgResp.headers.get("Content-Type") || "image/png";
  const outB64 = arrayBufferToBase64(await imgResp.arrayBuffer());
  return { imageBase64: outB64, mimeType: outMime, provider: "replicate" };
}

async function runCustom({ url, token, imageBase64, mimeType, task }) {
  const headers = { "Content-Type": "application/json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const resp = await fetchWithTimeout(url, {
    method: "POST",
    headers,
    body: JSON.stringify({ imageBase64, mimeType, task }),
  });
  if (!resp.ok) {
    const text = await resp.text().catch(() => "");
    throw new Error(`Custom AI HTTP ${resp.status}: ${text.slice(0, 240)}`);
  }
  const data = await resp.json();
  if (!data?.imageBase64) {
    throw new Error("Custom AI response missing imageBase64");
  }
  return {
    imageBase64: data.imageBase64,
    mimeType: data.mimeType || "image/png",
    provider: "custom",
  };
}

export async function handleCncAiRequest(context, defaultTask) {
  try {
    const body = await context.request.json();
    const imageBase64 = typeof body?.imageBase64 === "string" ? body.imageBase64.trim() : "";
    const mimeType = typeof body?.mimeType === "string" ? body.mimeType.toLowerCase() : "image/png";
    const task = body?.task === "isolate" || defaultTask === "isolate" ? "isolate" : "lineart";

    if (!imageBase64) {
      return jsonResponse({ ok: false, error: "imageBase64 is required", fallback: true }, 400);
    }
    if (imageBase64.length > MAX_BASE64_BYTES) {
      return jsonResponse({ ok: false, error: "image payload exceeds 10 MiB limit", fallback: true }, 413);
    }
    if (!ALLOWED_MIMES.has(mimeType)) {
      return jsonResponse({ ok: false, error: `unsupported mimeType: ${mimeType}`, fallback: true }, 400);
    }

    const env = context.env || {};
    const byok = context.request.headers.get("X-Api-Key")?.trim() || (typeof body?.apiKey === "string" ? body.apiKey.trim() : "");
    const geminiKey = byok || env.GEMINI_API_KEY || "";
    const replicateToken = env.REPLICATE_API_TOKEN || "";
    const customUrl = env.AI_LINEART_URL || "";

    if (customUrl) {
      const res = await runCustom({ url: customUrl, token: env.AI_LINEART_TOKEN, imageBase64, mimeType, task });
      return jsonResponse({ ok: true, ...res });
    }
    if (geminiKey && body?.provider !== "replicate") {
      const res = await runGemini({
        apiKey: geminiKey,
        model: env.GEMINI_LINEART_MODEL || (typeof body?.model === "string" ? body.model : ""),
        imageBase64,
        mimeType,
        task,
      });
      return jsonResponse({ ok: true, ...res });
    }
    if (replicateToken) {
      const target =
        task === "isolate"
          ? env.REPLICATE_ISOLATE_VERSION || "cjwbw/rembg:fb8af171cfa1616ddcf1242c093f9c46bcada5ad4cf6f2fbe8b81b330ec5c003"
          : env.REPLICATE_LINEART_VERSION || "jagilley/controlnet-canny:aff48af9c68d162388d230a2ab003f68d2638d88307bdaf1c2f1ac95079c9613";
      const res = await runReplicate({ token: replicateToken, target, imageBase64, mimeType, task });
      return jsonResponse({ ok: true, ...res });
    }

    return jsonResponse(
      {
        ok: false,
        configured: false,
        fallback: true,
        reason: "No server-side AI API key configured; falling back to local CNC pipeline.",
      },
      200,
    );
  } catch (err) {
    return jsonResponse(
      {
        ok: false,
        fallback: true,
        error: err instanceof Error ? err.message : String(err),
      },
      200,
    );
  }
}
