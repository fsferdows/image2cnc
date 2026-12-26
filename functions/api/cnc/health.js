import { jsonResponse, onOptions } from "./_shared.js";

export function onRequestOptions() {
  return onOptions();
}

export function onRequestGet(context) {
  const env = context.env || {};
  const gemini = Boolean(env.GEMINI_API_KEY);
  const replicate = Boolean(env.REPLICATE_API_TOKEN);
  const custom = Boolean(env.AI_LINEART_URL);
  return jsonResponse({
    ok: true,
    aiConfigured: gemini || replicate || custom,
    providers: { gemini, replicate, custom },
  });
}
