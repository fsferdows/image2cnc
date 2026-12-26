import { handleCncAiRequest, onOptions } from "./_shared.js";

export function onRequestOptions() {
  return onOptions();
}

export function onRequestPost(context) {
  return handleCncAiRequest(context, "isolate");
}
