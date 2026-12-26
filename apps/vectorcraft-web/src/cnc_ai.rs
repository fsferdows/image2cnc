//! Browser async bridge to the Cloudflare Pages Function AI proxy (`/api/cnc/lineart`,
//! `/api/cnc/isolate`) with optional BYOK override from Preferences and automatic zero-config
//! fallback to the deterministic local pipeline when unconfigured or offline.

#![cfg(target_arch = "wasm32")]

use std::sync::Arc;

use serde_json::json;
use vectorcraft_ui_egui::{CncAiFn, CncAiInbox, CncAiRequest, CncAiResponse};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;

pub fn dispatcher(inbox: CncAiInbox, ctx: egui::Context) -> CncAiFn {
    Box::new(move |req: CncAiRequest| {
        let inbox = Arc::clone(&inbox);
        let ctx = ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let result = call_proxy(&req).await;
            let resp = CncAiResponse { doc_uid: req.doc_uid, node_id: req.node_id, task: req.task, result };
            inbox.lock().unwrap_or_else(|e| e.into_inner()).push(resp);
            ctx.request_repaint();
        });
    })
}

async fn call_proxy(req: &CncAiRequest) -> Result<Option<String>, String> {
    let window = web_sys::window().ok_or_else(|| "no browser window".to_string())?;
    let endpoint = if !req.endpoint.trim().is_empty() {
        req.endpoint.trim().to_string()
    } else if req.task == "isolate" {
        "/api/cnc/isolate".to_string()
    } else {
        "/api/cnc/lineart".to_string()
    };

    let b64 = vectorcraft_format::base64_encode(&req.image_bytes);
    let mime = if req.image_bytes.starts_with(b"\x89PNG") { "image/png" } else { "image/jpeg" };
    let body_str = json!({ "imageBase64": b64, "mimeType": mime }).to_string();

    let headers = web_sys::Headers::new().map_err(|e| format!("{e:?}"))?;
    headers.set("Content-Type", "application/json").map_err(|e| format!("{e:?}"))?;
    if !req.api_key.trim().is_empty() {
        headers.set("X-Api-Key", req.api_key.trim()).map_err(|e| format!("{e:?}"))?;
    }

    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_headers(&headers);
    init.set_body(&wasm_bindgen::JsValue::from_str(&body_str));
    init.set_mode(web_sys::RequestMode::Cors);

    let request = web_sys::Request::new_with_str_and_init(&endpoint, &init).map_err(|e| format!("{e:?}"))?;
    let resp_val = match JsFuture::from(window.fetch_with_request(&request)).await {
        Ok(v) => v,
        Err(_) => return Ok(None), // Offline / unreachable -> clean deterministic fallback.
    };
    let resp: web_sys::Response = resp_val.dyn_into().map_err(|_| "invalid HTTP response".to_string())?;
    if resp.status() == 404 || resp.status() == 501 || resp.status() == 503 {
        return Ok(None);
    }
    let text_promise = resp.text().map_err(|e| format!("{e:?}"))?;
    let text = JsFuture::from(text_promise)
        .await
        .map_err(|e| format!("{e:?}"))?
        .as_string()
        .unwrap_or_default();
    let parsed: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    if parsed["fallback"] == true || parsed["configured"] == false {
        return Ok(None);
    }
    if parsed["ok"] == true
        && let Some(png_b64) = parsed["pngBase64"].as_str().filter(|s| !s.is_empty())
    {
        return Ok(Some(png_b64.to_string()));
    }
    if let Some(err) = parsed["error"].as_str().filter(|s| !s.is_empty()) {
        return Err(err.to_string());
    }
    Ok(None)
}
