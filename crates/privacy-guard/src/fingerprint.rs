use crate::policy::PrivacyPolicy;
use rand::RngCore;
use rand::rngs::OsRng;
use sha2::{Digest, Sha256};

/// CSPRNG seed generated once per browser session and kept solely in RAM.
#[derive(Debug, Clone)]
pub struct SessionSeed {
    hex: String,
}

impl SessionSeed {
    pub fn random() -> Self {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let mut hex = String::with_capacity(64);
        for b in bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        Self { hex }
    }

    pub fn from_raw(input: &str) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(input.as_bytes());
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{b:02x}");
        }
        Self { hex }
    }

    pub fn as_hex(&self) -> &str {
        &self.hex
    }
}

/// Builds a deterministic per-session, per-origin anti-fingerprinting script to inject
/// BEFORE any page script runs (`AddScriptToEvaluateOnNewDocument`).
pub fn build_anti_fingerprint_script(seed: &SessionSeed, policy: &PrivacyPolicy) -> String {
    if !policy.anti_fingerprint_enabled {
        return String::new();
    }

    let webrtc_guard = if policy.strict_webrtc_guard {
        "true"
    } else {
        "false"
    };
    let seed_escaped = seed.as_hex();

    // Collect per-site anti-fingerprinting opt-out hosts as a safe JS string array literal.
    let mut disabled_hosts: Vec<String> = policy
        .overrides
        .iter()
        .filter(|(_, o)| o.anti_fingerprint_disabled)
        .map(|(h, _)| h.to_ascii_lowercase())
        .collect();
    disabled_hosts.sort();
    let disabled_hosts_js = format!(
        "[{}]",
        disabled_hosts
            .iter()
            .map(|h| {
                let esc = h.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{esc}\"")
            })
            .collect::<Vec<_>>()
            .join(",")
    );

    format!(
        r#"(function() {{
  'use strict';
  if (window.__aegisGuardApplied) return;
  Object.defineProperty(window, '__aegisGuardApplied', {{ value: true, configurable: false }});

  const SEED = "{seed_escaped}";
  const STRICT_WEBRTC = {webrtc_guard};
  const HOST = (typeof location !== 'undefined' && location.hostname) ? location.hostname.toLowerCase() : 'local';
  const DISABLED_HOSTS = {disabled_hosts_js};
  if (DISABLED_HOSTS.indexOf(HOST) !== -1) return;

  // FNV-1a 32-bit deterministic hash seeded per session + origin hostname
  function hash32(str) {{
    let h = 2166136261 >>> 0;
    for (let i = 0; i < str.length; i++) {{
      h ^= str.charCodeAt(i);
      h = Math.imul(h, 16777619) >>> 0;
    }}
    return h >>> 0;
  }}

  const originHash = hash32(SEED + "|" + HOST);

  function nextSign(idx) {{
    const x = hash32(originHash + ":" + idx);
    return (x & 1) === 0 ? 1 : -1;
  }}

  // 1. Deterministic subtle Canvas 2D readback perturbation
  try {{
    const origGetImageData = CanvasRenderingContext2D.prototype.getImageData;
    const origToDataURL = HTMLCanvasElement.prototype.toDataURL;

    function perturbImageData(img) {{
      const d = img.data;
      // Force odd stride so (i & 3) cycles through all RGBA channels even when d.length / 64 is a multiple of 4 (e.g. 300x150).
      const step = Math.max(17, Math.floor(d.length / 64)) | 1;
      for (let i = (originHash % 3); i < d.length; i += step) {{
        const idx = (i & 3) === 3 ? i - 1 : i;
        const delta = nextSign(idx);
        const v = d[idx] + delta;
        d[idx] = v < 0 ? 0 : (v > 255 ? 255 : v);
      }}
      return img;
    }}

    CanvasRenderingContext2D.prototype.getImageData = function(sx, sy, sw, sh, settings) {{
      const res = origGetImageData.call(this, sx, sy, sw, sh, settings);
      return perturbImageData(res);
    }};

    function makePerturbedClone(canvas) {{
      const w = canvas.width, h = canvas.height;
      if (w > 0 && h > 0 && w * h <= 2000000) {{
        const ctx = canvas.getContext('2d');
        if (ctx) {{
          const clone = document.createElement('canvas');
          clone.width = w;
          clone.height = h;
          const cctx = clone.getContext('2d');
          if (cctx) {{
            cctx.drawImage(canvas, 0, 0);
            const img = origGetImageData.call(cctx, 0, 0, Math.min(w, 64), Math.min(h, 64));
            cctx.putImageData(perturbImageData(img), 0, 0);
            return clone;
          }}
        }}
      }}
      return null;
    }}

    HTMLCanvasElement.prototype.toDataURL = function() {{
      try {{
        const clone = makePerturbedClone(this);
        if (clone) return origToDataURL.apply(clone, arguments);
      }} catch (_) {{}}
      return origToDataURL.apply(this, arguments);
    }};

    if (HTMLCanvasElement.prototype.toBlob) {{
      const origToBlob = HTMLCanvasElement.prototype.toBlob;
      HTMLCanvasElement.prototype.toBlob = function() {{
        try {{
          const clone = makePerturbedClone(this);
          if (clone) return origToBlob.apply(clone, arguments);
        }} catch (_) {{}}
        return origToBlob.apply(this, arguments);
      }};
    }}

    if (typeof OffscreenCanvasRenderingContext2D !== 'undefined' && OffscreenCanvasRenderingContext2D.prototype.getImageData) {{
      const origOffGetImageData = OffscreenCanvasRenderingContext2D.prototype.getImageData;
      OffscreenCanvasRenderingContext2D.prototype.getImageData = function(sx, sy, sw, sh, settings) {{
        const res = origOffGetImageData.call(this, sx, sy, sw, sh, settings);
        return perturbImageData(res);
      }};
    }}
    if (typeof OffscreenCanvas !== 'undefined' && OffscreenCanvas.prototype.convertToBlob) {{
      const origConvertToBlob = OffscreenCanvas.prototype.convertToBlob;
      OffscreenCanvas.prototype.convertToBlob = function() {{
        try {{
          const w = this.width, h = this.height;
          if (w > 0 && h > 0 && w * h <= 2000000) {{
            const ctx = this.getContext('2d');
            if (ctx && typeof OffscreenCanvasRenderingContext2D !== 'undefined') {{
              const img = ctx.getImageData(0, 0, Math.min(w, 64), Math.min(h, 64));
              ctx.putImageData(img, 0, 0);
            }}
          }}
        }} catch (_) {{}}
        return origConvertToBlob.apply(this, arguments);
      }};
    }}
  }} catch (_) {{}}

  // 2. WebGL vendor/renderer normalization
  try {{
    const patchWebGL = (Proto) => {{
      if (!Proto || !Proto.prototype || !Proto.prototype.getParameter) return;
      const orig = Proto.prototype.getParameter;
      Proto.prototype.getParameter = function(param) {{
        if (param === 37445) return 'Generic WebGL Vendor';
        if (param === 37446) return 'Generic WebGL Renderer';
        return orig.call(this, param);
      }};
    }};
    if (typeof WebGLRenderingContext !== 'undefined') patchWebGL(WebGLRenderingContext);
    if (typeof WebGL2RenderingContext !== 'undefined') patchWebGL(WebGL2RenderingContext);
  }} catch (_) {{}}

  // 3. Deterministic micro-noise on AudioBuffer channel readback
  try {{
    if (typeof AudioBuffer !== 'undefined' && AudioBuffer.prototype.getChannelData) {{
      const origGetChannel = AudioBuffer.prototype.getChannelData;
      AudioBuffer.prototype.getChannelData = function(channel) {{
        const data = origGetChannel.call(this, channel);
        if (data && data.length > 0 && !data.__aegisNoised) {{
          const sign = nextSign(channel + data.length);
          const stride = Math.max(64, Math.floor(data.length / 32));
          for (let i = 0; i < data.length; i += stride) {{
            data[i] = data[i] + sign * 1e-7;
          }}
          try {{ Object.defineProperty(data, '__aegisNoised', {{ value: true }}); }} catch (_) {{}}
        }}
        return data;
      }};
    }}
  }} catch (_) {{}}

  // 4. Hardware fingerprint capping & intrusive API reduction
  try {{
    Object.defineProperty(navigator, 'hardwareConcurrency', {{ get: () => 4, configurable: true }});
  }} catch (_) {{}}
  try {{
    Object.defineProperty(navigator, 'deviceMemory', {{ get: () => 4, configurable: true }});
  }} catch (_) {{}}
  try {{
    if ('getBattery' in navigator) {{
      navigator.getBattery = () => Promise.reject(new DOMException('Disabled by AegisLite', 'NotAllowedError'));
    }}
  }} catch (_) {{}}
  try {{
    if (navigator.userAgentData && navigator.userAgentData.getHighEntropyValues) {{
      navigator.userAgentData.getHighEntropyValues = () => Promise.resolve({{
        architecture: 'x86',
        bitness: '64',
        model: '',
        platform: 'Windows',
        platformVersion: '10.0.0',
        fullVersionList: [],
      }});
    }}
  }} catch (_) {{}}

  // 5. Coarse performance.now() timer (0.1ms resolution)
  try {{
    if (typeof performance !== 'undefined' && performance.now) {{
      const origNow = performance.now.bind(performance);
      performance.now = () => Math.round(origNow() * 10) / 10;
    }}
  }} catch (_) {{}}

  // 6. WebRTC IP leak protection (strip host/srflx ICE candidates when strict guard is enabled)
  if (STRICT_WEBRTC && typeof RTCPeerConnection !== 'undefined') {{
    try {{
      const OrigRTC = window.RTCPeerConnection;
      window.RTCPeerConnection = function(config, constraints) {{
        const safeConfig = Object.assign({{}}, config || {{}}, {{ iceTransportPolicy: 'relay' }});
        return new OrigRTC(safeConfig, constraints);
      }};
      window.RTCPeerConnection.prototype = OrigRTC.prototype;
      if (window.webkitRTCPeerConnection) {{
        window.webkitRTCPeerConnection = window.RTCPeerConnection;
      }}
    }} catch (_) {{}}
  }}
}})();"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_deterministic_script_when_enabled() {
        let seed = SessionSeed::from_raw("fixed-test-seed");
        let policy = PrivacyPolicy::default();
        let s1 = build_anti_fingerprint_script(&seed, &policy);
        let s2 = build_anti_fingerprint_script(&seed, &policy);
        assert_eq!(s1, s2);
        assert!(s1.contains("Generic WebGL Vendor"));
        assert!(s1.contains("iceTransportPolicy: 'relay'"));
        assert!(s1.contains(seed.as_hex()));
        // Verify odd stride & non-alpha start so standard canvas sizes (e.g. 300x150) are always perturbed
        assert!(s1.contains("| 1;"));
        assert!(s1.contains("originHash % 3"));
        assert!(s1.contains("HTMLCanvasElement.prototype.toBlob"));
        assert!(s1.contains("OffscreenCanvasRenderingContext2D"));
        assert!(s1.contains("OffscreenCanvas.prototype.convertToBlob"));
        assert!(s1.contains("getHighEntropyValues"));

        // Verify per-site anti_fingerprint_disabled override is encoded into DISABLED_HOSTS
        let mut with_override = PrivacyPolicy::default();
        with_override.overrides.insert(
            "CanvasApp.Example".to_string(),
            crate::policy::SiteOverride {
                anti_fingerprint_disabled: true,
                ..Default::default()
            },
        );
        let s_ov = build_anti_fingerprint_script(&seed, &with_override);
        assert!(s_ov.contains("DISABLED_HOSTS = [\"canvasapp.example\"]"));

        let disabled = PrivacyPolicy {
            anti_fingerprint_enabled: false,
            ..Default::default()
        };
        assert!(build_anti_fingerprint_script(&seed, &disabled).is_empty());
    }
}
