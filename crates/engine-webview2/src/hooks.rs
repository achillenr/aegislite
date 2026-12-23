use engine_api::{DetectedStream, EngineEvent};
use net_shield::{
    RequestVerdict, ShieldState, clean_tracking_params, detect_media_from_content_type,
    detect_media_from_url,
};
use privacy_guard::PrivacyPolicy;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, RwLock};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, COREWEBVIEW2_WEB_RESOURCE_CONTEXT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST, ICoreWebView2, ICoreWebView2_2,
    ICoreWebView2_4, ICoreWebView2Environment,
};
use webview2_com::{
    DocumentTitleChangedEventHandler, DownloadStartingEventHandler, HistoryChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProcessFailedEventHandler, WebResourceRequestedEventHandler,
    WebResourceResponseReceivedEventHandler, take_pwstr,
};
use windows::Win32::System::Com::IStream;
use windows_core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR, w};

#[derive(Default)]
struct HookTracker {
    current_document_url: String,
    upgraded_http_pair: Option<(String, String)>,
}

fn resource_context_to_str(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
        "document"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET {
        "stylesheet"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE {
        "image"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA {
        "media"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT {
        "font"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT {
        "script"
    } else if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST
        || ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH
    {
        "xhr"
    } else {
        "other"
    }
}

type EventNotifier = Option<Arc<dyn Fn() + Send + Sync>>;

fn send_event(tx: &Sender<EngineEvent>, notifier: &EventNotifier, ev: EngineEvent) {
    let _ = tx.send(ev);
    if let Some(cb) = notifier {
        cb();
    }
}

#[derive(Default)]
pub struct HookTokens {
    nav_starting: Option<i64>,
    web_resource_requested: Option<i64>,
    web_resource_response_received: Option<i64>,
    nav_completed: Option<i64>,
    history_changed: Option<i64>,
    title_changed: Option<i64>,
    new_window_requested: Option<i64>,
    process_failed: Option<i64>,
    download_starting: Option<i64>,
}

impl HookTokens {
    /// Explicitly unregisters all COM event handlers from `webview` to break COM reference cycles.
    pub fn unregister(&mut self, webview: &ICoreWebView2) {
        // SAFETY: Removing previously registered event tokens on a valid `ICoreWebView2` instance.
        unsafe {
            if let Some(t) = self.nav_starting.take() {
                let _ = webview.remove_NavigationStarting(t);
            }
            if let Some(t) = self.web_resource_requested.take() {
                let _ = webview.remove_WebResourceRequested(t);
            }
            if let Some(t) = self.web_resource_response_received.take()
                && let Ok(wv2) = webview.cast::<ICoreWebView2_2>()
            {
                let _ = wv2.remove_WebResourceResponseReceived(t);
            }
            if let Some(t) = self.nav_completed.take() {
                let _ = webview.remove_NavigationCompleted(t);
            }
            if let Some(t) = self.history_changed.take() {
                let _ = webview.remove_HistoryChanged(t);
            }
            if let Some(t) = self.title_changed.take() {
                let _ = webview.remove_DocumentTitleChanged(t);
            }
            if let Some(t) = self.new_window_requested.take() {
                let _ = webview.remove_NewWindowRequested(t);
            }
            if let Some(t) = self.process_failed.take() {
                let _ = webview.remove_ProcessFailed(t);
            }
            if let Some(t) = self.download_starting.take()
                && let Ok(wv4) = webview.cast::<ICoreWebView2_4>()
            {
                let _ = wv4.remove_DownloadStarting(t);
            }
        }
    }
}

pub fn install_tab_hooks(
    tab_id: u64,
    webview: &ICoreWebView2,
    env: &ICoreWebView2Environment,
    shield: Arc<ShieldState>,
    privacy_policy: Arc<RwLock<PrivacyPolicy>>,
    tx: Sender<EngineEvent>,
    notifier: EventNotifier,
) -> HookTokens {
    let mut tokens = HookTokens::default();
    let tracker = Arc::new(Mutex::new(HookTracker::default()));

    // Register WebResourceRequested filter for all resource types
    // SAFETY: Valid filter wildcard and COM context constant.
    let _ = unsafe {
        webview.AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
    };

    // 1. NavigationStarting: URL cleaning, direct media redirect to libmpv, HTTPS-Only enforcement
    {
        let wv = webview.clone();
        let shield_c = Arc::clone(&shield);
        let policy_c = Arc::clone(&privacy_policy);
        let trk = Arc::clone(&tracker);
        let tx_c = tx.clone();
        let notify_c = notifier.clone();

        let handler = NavigationStartingEventHandler::create(Box::new(move |_sender, args_opt| {
            let Some(args) = args_opt else {
                return Ok(());
            };
            let mut uri_raw = PWSTR::null();
            // SAFETY: Reading navigation target URI into CoTaskMem-allocated PWSTR.
            if unsafe { args.Uri(&mut uri_raw) }.is_err() {
                return Ok(());
            }
            let uri = take_pwstr(uri_raw);
            if uri.is_empty() {
                return Ok(());
            }

            let cfg = shield_c.current_config();

            // A) Strip tracking parameters first when enabled in config
            if cfg.strip_tracking_params
                && let Some(cleaned) = clean_tracking_params(&uri)
            {
                let h = HSTRING::from(cleaned.as_str());
                // SAFETY: Cancel dirty navigation and re-navigate to cleaned URL.
                unsafe {
                    let _ = args.SetCancel(true);
                    let _ = wv.Navigate(PCWSTR::from_raw(h.as_ptr()));
                }
                return Ok(());
            }

            // B) Intercept direct media URLs (.mp4, .mkv, .avi, .webm, .m3u8, .mpd) into native libmpv
            if let Some(fmt) = detect_media_from_url(&uri) {
                // SAFETY: Cancel browser playback so libmpv handles the video natively.
                let _ = unsafe { args.SetCancel(true) };
                send_event(
                    &tx_c,
                    &notify_c,
                    EngineEvent::DirectMediaDetected {
                        tab_id,
                        url: uri,
                        format_label: fmt.label().to_string(),
                    },
                );
                return Ok(());
            }

            // C) Strict HTTPS-Only upgrade
            if let Ok(mut parsed) = url::Url::parse(&uri) {
                let host = parsed.host_str().unwrap_or("").to_string();
                let exempt = shield_c.is_http_exempt(&host)
                    || policy_c
                        .read()
                        .is_ok_and(|p| p.is_http_allowed_temporarily(&host));

                if cfg.https_only && parsed.scheme().eq_ignore_ascii_case("http") && !exempt {
                    if parsed.set_scheme("https").is_ok() {
                        let upgraded: String = parsed.into();
                        shield_c.record_https_upgrade();
                        if let Ok(mut g) = trk.lock() {
                            g.upgraded_http_pair = Some((upgraded.clone(), uri));
                        }
                        let h = HSTRING::from(upgraded.as_str());
                        // SAFETY: Cancel clear-HTTP navigation and retry over HTTPS.
                        unsafe {
                            let _ = args.SetCancel(true);
                            let _ = wv.Navigate(PCWSTR::from_raw(h.as_ptr()));
                        }
                        return Ok(());
                    }
                } else if let Ok(mut g) = trk.lock() {
                    g.current_document_url = uri;
                    if !parsed.scheme().eq_ignore_ascii_case("https") {
                        g.upgraded_http_pair = None;
                    }
                }
            }

            send_event(
                &tx_c,
                &notify_c,
                EngineEvent::LoadingChanged {
                    tab_id,
                    is_loading: true,
                },
            );
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: Registering NavigationStarting handler.
        if unsafe { webview.add_NavigationStarting(&handler, &mut token) }.is_ok() {
            tokens.nav_starting = Some(token);
        }
    }

    // 2. WebResourceRequested: synchronous adblock-rust + telemetry blocking + header privacy
    {
        let env_c = env.clone();
        let shield_c = Arc::clone(&shield);
        let policy_c = Arc::clone(&privacy_policy);
        let trk = Arc::clone(&tracker);
        let tx_c = tx.clone();
        let notify_c = notifier.clone();

        let handler =
            WebResourceRequestedEventHandler::create(Box::new(move |_sender, args_opt| {
                let Some(args) = args_opt else {
                    return Ok(());
                };
                // SAFETY: Reading request interface.
                let Ok(req) = (unsafe { args.Request() }) else {
                    return Ok(());
                };
                let mut uri_raw = PWSTR::null();
                // SAFETY: Reading request URI.
                if unsafe { req.Uri(&mut uri_raw) }.is_err() {
                    return Ok(());
                }
                let uri = take_pwstr(uri_raw);
                if uri.is_empty() {
                    return Ok(());
                }

                let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                // SAFETY: Reading resource context enum.
                let _ = unsafe { args.ResourceContext(&mut ctx) };
                let rtype = resource_context_to_str(ctx);

                let source_url = trk
                    .lock()
                    .ok()
                    .map(|g| g.current_document_url.clone())
                    .unwrap_or_default();

                let effective_source = if source_url.is_empty() {
                    uri.as_str()
                } else {
                    source_url.as_str()
                };

                // Per-site adblock override disables ONLY adblock (never OS/Edge telemetry blocking).
                let site_adblock_disabled = url::Url::parse(effective_source)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
                    .is_some_and(|host| {
                        policy_c.read().is_ok_and(|p| {
                            p.overrides.get(&host).is_some_and(|o| o.adblock_disabled)
                        })
                    });

                match shield_c.evaluate_request_ex(
                    &uri,
                    effective_source,
                    rtype,
                    site_adblock_disabled,
                ) {
                    RequestVerdict::BlockTelemetry => {
                        if let Ok(resp) = unsafe {
                            env_c.CreateWebResourceResponse(
                                None::<&IStream>,
                                403,
                                w!("Blocked Telemetry"),
                                w!("Content-Type: text/plain"),
                            )
                        } {
                            // SAFETY: Supplying empty 403 response cancels network load.
                            let _ = unsafe { args.SetResponse(&resp) };
                        }
                        send_event(
                            &tx_c,
                            &notify_c,
                            EngineEvent::ResourceBlocked {
                                tab_id,
                                url: uri,
                                reason: "telemetry".to_string(),
                            },
                        );
                        return Ok(());
                    }
                    RequestVerdict::BlockAdblock(rule) => {
                        if let Ok(resp) = unsafe {
                            env_c.CreateWebResourceResponse(
                                None::<&IStream>,
                                403,
                                w!("Blocked by AegisLite"),
                                w!("Content-Type: text/plain"),
                            )
                        } {
                            // SAFETY: Supplying empty 403 response cancels network load.
                            let _ = unsafe { args.SetResponse(&resp) };
                        }
                        send_event(
                            &tx_c,
                            &notify_c,
                            EngineEvent::ResourceBlocked {
                                tab_id,
                                url: uri,
                                reason: rule.unwrap_or_else(|| "adblock".to_string()),
                            },
                        );
                        return Ok(());
                    }
                    _ => {}
                }

                // Privacy headers: DNT + strict cross-site Referer trimming (only when Referer already exists)
                if let Ok(headers) = unsafe { req.Headers() } {
                    let (send_dnt, strip_ref, anti_fp) = policy_c
                        .read()
                        .map(|p| {
                            (
                                p.send_dnt_header,
                                p.strip_cross_site_referrer,
                                p.anti_fingerprint_enabled,
                            )
                        })
                        .unwrap_or((true, true, true));

                    if send_dnt {
                        // SAFETY: Setting DNT header on outgoing HTTP request.
                        let _ = unsafe { headers.SetHeader(w!("DNT"), w!("1")) };
                    }
                    if anti_fp {
                        // Strip high-entropy User-Agent Client Hints headers to reduce passive fingerprinting.
                        // SAFETY: Removing optional Client Hints headers on valid request header collection.
                        unsafe {
                            let _ = headers.RemoveHeader(w!("Sec-CH-UA-Full-Version-List"));
                            let _ = headers.RemoveHeader(w!("Sec-CH-UA-Platform-Version"));
                            let _ = headers.RemoveHeader(w!("Sec-CH-UA-Model"));
                            let _ = headers.RemoveHeader(w!("Sec-CH-UA-Arch"));
                            let _ = headers.RemoveHeader(w!("Sec-CH-UA-Bitness"));
                        }
                    }
                    if strip_ref {
                        let mut has_referer = BOOL(0);
                        // SAFETY: Checking whether a Referer header already exists before trimming it.
                        let referer_present =
                            unsafe { headers.Contains(w!("Referer"), &mut has_referer) }.is_ok()
                                && has_referer.as_bool();
                        if referer_present
                            && let (Ok(target_u), Ok(src_u)) =
                                (url::Url::parse(&uri), url::Url::parse(effective_source))
                            && target_u.host_str() != src_u.host_str()
                        {
                            // Truncate existing cross-origin Referer to bare origin without leaking path/query
                            let origin = src_u.origin().ascii_serialization();
                            if origin != "null" {
                                let origin_h = HSTRING::from(format!("{origin}/"));
                                // SAFETY: Replacing full path Referer with origin-only Referer.
                                let _ = unsafe {
                                    headers.SetHeader(
                                        w!("Referer"),
                                        PCWSTR::from_raw(origin_h.as_ptr()),
                                    )
                                };
                            }
                        }
                    }
                }

                Ok(())
            }));
        let mut token = 0i64;
        // SAFETY: Registering WebResourceRequested handler.
        if unsafe { webview.add_WebResourceRequested(&handler, &mut token) }.is_ok() {
            tokens.web_resource_requested = Some(token);
        }
    }

    // 3. WebResourceResponseReceived: sniff video/HLS/DASH Content-Type or URL for 1-click libmpv switch
    {
        let tx_c = tx.clone();
        let notify_c = notifier.clone();
        let handler =
            WebResourceResponseReceivedEventHandler::create(Box::new(move |_sender, args_opt| {
                let Some(args) = args_opt else {
                    return Ok(());
                };
                let Ok(req) = (unsafe { args.Request() }) else {
                    return Ok(());
                };
                let mut uri_raw = PWSTR::null();
                if unsafe { req.Uri(&mut uri_raw) }.is_err() {
                    return Ok(());
                }
                let uri = take_pwstr(uri_raw);

                let mut ct = String::new();
                if let Ok(resp) = unsafe { args.Response() }
                    && let Ok(headers) = unsafe { resp.Headers() }
                {
                    let mut ct_raw = PWSTR::null();
                    if unsafe { headers.GetHeader(w!("Content-Type"), &mut ct_raw) }.is_ok() {
                        ct = take_pwstr(ct_raw);
                    }
                }

                let detected = if !ct.is_empty() {
                    detect_media_from_content_type(&ct).or_else(|| detect_media_from_url(&uri))
                } else {
                    detect_media_from_url(&uri)
                };
                if let Some(fmt) = detected {
                    send_event(
                        &tx_c,
                        &notify_c,
                        EngineEvent::MediaStreamDetected {
                            tab_id,
                            stream: DetectedStream {
                                url: uri,
                                content_type: ct,
                                format_label: fmt.label().to_string(),
                            },
                        },
                    );
                }
                Ok(())
            }));
        let mut token = 0i64;
        if let Ok(wv2) = webview.cast::<ICoreWebView2_2>()
            && unsafe { wv2.add_WebResourceResponseReceived(&handler, &mut token) }.is_ok()
        {
            tokens.web_resource_response_received = Some(token);
        }
    }

    // 4. NavigationCompleted: update loading indicator & surface HTTPS-Only failures
    {
        let wv = webview.clone();
        let trk = Arc::clone(&tracker);
        let tx_c = tx.clone();
        let notify_c = notifier.clone();
        let handler =
            NavigationCompletedEventHandler::create(Box::new(move |_sender, args_opt| {
                send_event(
                    &tx_c,
                    &notify_c,
                    EngineEvent::LoadingChanged {
                        tab_id,
                        is_loading: false,
                    },
                );

                let mut src_raw = PWSTR::null();
                let current_url = if unsafe { wv.Source(&mut src_raw) }.is_ok() {
                    take_pwstr(src_raw)
                } else {
                    String::new()
                };

                if let Some(args) = args_opt {
                    let mut is_success = BOOL(1);
                    // SAFETY: Querying navigation completion status.
                    let _ = unsafe { args.IsSuccess(&mut is_success) };
                    if !is_success.as_bool() {
                        let mut err_status = Default::default();
                        // SAFETY: Querying WebView2 error code.
                        let _ = unsafe { args.WebErrorStatus(&mut err_status) };
                        let cancelled =
                            err_status == COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED;
                        if !cancelled
                            && let Ok(mut g) = trk.lock()
                            && let Some((attempted_https, original_http)) =
                                g.upgraded_http_pair.take()
                        {
                            let cur_norm = current_url.trim_end_matches('/');
                            let att_norm = attempted_https.trim_end_matches('/');
                            if current_url.is_empty()
                                || cur_norm == att_norm
                                || current_url.starts_with(&attempted_https)
                                || current_url == "about:blank"
                            {
                                send_event(
                                    &tx_c,
                                    &notify_c,
                                    EngineEvent::HttpsUpgradeFailed {
                                        tab_id,
                                        attempted_https_url: attempted_https,
                                        original_http_url: original_http,
                                        reason: format!("HTTPS error status {:?}", err_status.0),
                                    },
                                );
                                return Ok(());
                            }
                        }
                    } else if let Ok(mut g) = trk.lock() {
                        g.upgraded_http_pair = None;
                        if !current_url.is_empty() {
                            g.current_document_url = current_url.clone();
                        }
                    }
                }

                let mut back = BOOL(0);
                let mut fwd = BOOL(0);
                // SAFETY: Reading navigation history capabilities.
                unsafe {
                    let _ = wv.CanGoBack(&mut back);
                    let _ = wv.CanGoForward(&mut fwd);
                }
                if !current_url.is_empty() {
                    send_event(
                        &tx_c,
                        &notify_c,
                        EngineEvent::UrlChanged {
                            tab_id,
                            url: current_url,
                            can_go_back: back.as_bool(),
                            can_go_forward: fwd.as_bool(),
                        },
                    );
                }
                Ok(())
            }));
        let mut token = 0i64;
        // SAFETY: Registering NavigationCompleted handler.
        if unsafe { webview.add_NavigationCompleted(&handler, &mut token) }.is_ok() {
            tokens.nav_completed = Some(token);
        }
    }

    // 5. HistoryChanged: keep URL & back/forward buttons synchronized on SPA transitions
    {
        let wv = webview.clone();
        let tx_c = tx.clone();
        let notify_c = notifier.clone();
        let handler = HistoryChangedEventHandler::create(Box::new(move |_sender, _args| {
            let mut src_raw = PWSTR::null();
            let mut back = BOOL(0);
            let mut fwd = BOOL(0);
            // SAFETY: Querying Source and history flags on STA thread.
            unsafe {
                if wv.Source(&mut src_raw).is_ok() {
                    let url = take_pwstr(src_raw);
                    let _ = wv.CanGoBack(&mut back);
                    let _ = wv.CanGoForward(&mut fwd);
                    send_event(
                        &tx_c,
                        &notify_c,
                        EngineEvent::UrlChanged {
                            tab_id,
                            url,
                            can_go_back: back.as_bool(),
                            can_go_forward: fwd.as_bool(),
                        },
                    );
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: Registering HistoryChanged handler.
        if unsafe { webview.add_HistoryChanged(&handler, &mut token) }.is_ok() {
            tokens.history_changed = Some(token);
        }
    }

    // 6. DocumentTitleChanged
    {
        let wv = webview.clone();
        let tx_c = tx.clone();
        let notify_c = notifier.clone();
        let handler = DocumentTitleChangedEventHandler::create(Box::new(move |_sender, _args| {
            let mut title_raw = PWSTR::null();
            // SAFETY: Querying document title on STA thread.
            if unsafe { wv.DocumentTitle(&mut title_raw) }.is_ok() {
                let title = take_pwstr(title_raw);
                send_event(
                    &tx_c,
                    &notify_c,
                    EngineEvent::TitleChanged { tab_id, title },
                );
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: Registering DocumentTitleChanged handler.
        if unsafe { webview.add_DocumentTitleChanged(&handler, &mut token) }.is_ok() {
            tokens.title_changed = Some(token);
        }
    }

    // 7. NewWindowRequested: open popups as clean tabs inside AegisLite instead of unguarded popups
    {
        let tx_c = tx.clone();
        let notify_c = notifier.clone();
        let handler = NewWindowRequestedEventHandler::create(Box::new(move |_sender, args_opt| {
            if let Some(args) = args_opt {
                let mut uri_raw = PWSTR::null();
                // SAFETY: Reading requested popup URI and marking handled.
                if unsafe { args.Uri(&mut uri_raw) }.is_ok() {
                    let url = take_pwstr(uri_raw);
                    let _ = unsafe { args.SetHandled(true) };
                    if !url.is_empty() {
                        send_event(&tx_c, &notify_c, EngineEvent::OpenNewTabRequested { url });
                    }
                }
            }
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: Registering NewWindowRequested handler.
        if unsafe { webview.add_NewWindowRequested(&handler, &mut token) }.is_ok() {
            tokens.new_window_requested = Some(token);
        }
    }

    // 8. ProcessFailed: surface renderer crash cleanly
    {
        let tx_c = tx.clone();
        let notify_c = notifier.clone();
        let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args_opt| {
            let reason = if let Some(args) = args_opt {
                let mut kind = Default::default();
                // SAFETY: Reading ProcessFailedKind enum.
                let _ = unsafe { args.ProcessFailedKind(&mut kind) };
                format!("WebView2 process failure ({:?})", kind.0)
            } else {
                "WebView2 process failure".to_string()
            };
            send_event(&tx_c, &notify_c, EngineEvent::TabFailed { tab_id, reason });
            Ok(())
        }));
        let mut token = 0i64;
        // SAFETY: Registering ProcessFailed handler.
        if unsafe { webview.add_ProcessFailed(&handler, &mut token) }.is_ok() {
            tokens.process_failed = Some(token);
        }
    }

    // 9. DownloadStarting: sanitize filenames against traversal/reserved names, avoid silent overwrites, and report to UI
    {
        let tx_c = tx;
        let notify_c = notifier;
        let handler = DownloadStartingEventHandler::create(Box::new(move |_sender, args_opt| {
            if let Some(args) = args_opt {
                let mut path_raw = PWSTR::null();
                let raw_path = if unsafe { args.ResultFilePath(&mut path_raw) }.is_ok() {
                    take_pwstr(path_raw)
                } else {
                    String::new()
                };
                let final_path = if !raw_path.is_empty() {
                    let orig = PathBuf::from(&raw_path);
                    let parent = orig
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(std::env::temp_dir);
                    let raw_name = orig
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("download");
                    let safe_name = sanitize_download_filename(raw_name);
                    let unique = resolve_unique_download_path(&parent, &safe_name);
                    let unique_str = unique.to_string_lossy().into_owned();
                    let h = HSTRING::from(unique_str.as_str());
                    // SAFETY: Redirecting download target to sanitized, collision-free path.
                    let _ = unsafe { args.SetResultFilePath(PCWSTR::from_raw(h.as_ptr())) };
                    unique_str
                } else {
                    String::new()
                };
                let uri = if let Ok(op) = unsafe { args.DownloadOperation() } {
                    let mut uri_raw = PWSTR::null();
                    if unsafe { op.Uri(&mut uri_raw) }.is_ok() {
                        take_pwstr(uri_raw)
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                send_event(
                    &tx_c,
                    &notify_c,
                    EngineEvent::DownloadStarted {
                        tab_id,
                        uri,
                        path: final_path,
                    },
                );
            }
            Ok(())
        }));
        let mut token = 0i64;
        if let Ok(wv4) = webview.cast::<ICoreWebView2_4>()
            && unsafe { wv4.add_DownloadStarting(&handler, &mut token) }.is_ok()
        {
            tokens.download_starting = Some(token);
        }
    }

    tokens
}

/// Sanitizes a download filename against path traversal (`../`), Windows forbidden characters,
/// control characters, trailing dots/spaces, and Windows reserved device names (`CON`, `NUL`, etc.).
pub fn sanitize_download_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    while cleaned.ends_with(['.', ' ']) {
        cleaned.pop();
    }
    let cleaned = cleaned.trim_start_matches(['.', ' ']);
    if cleaned.is_empty() {
        return "download".to_string();
    }
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or(cleaned)
        .to_ascii_uppercase();
    let is_reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    let mut out = if is_reserved {
        format!("_{cleaned}")
    } else {
        cleaned.to_string()
    };
    if out.len() > 200 {
        out.truncate(200);
    }
    out
}

/// Resolves a collision-free destination path inside `dir` without overwriting existing files.
pub fn resolve_unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = path.extension().and_then(|e| e.to_str());
    for idx in 1..=9999u32 {
        let next_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({idx}).{e}"),
            _ => format!("{stem} ({idx})"),
        };
        let next = dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    candidate
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_traversal_illegal_chars_and_windows_reserved_download_names() {
        assert_eq!(sanitize_download_filename("../../evil.exe"), "evil.exe");
        assert_eq!(
            sanitize_download_filename("..\\..\\secret.txt"),
            "secret.txt"
        );
        assert_eq!(sanitize_download_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_download_filename("nul"), "_nul");
        assert_eq!(
            sanitize_download_filename("report:2026?.pdf. "),
            "report_2026_.pdf"
        );
        assert_eq!(sanitize_download_filename("...   "), "download");
    }

    #[test]
    fn resolves_unique_download_path_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("aegislite-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test dir");

        let p1 = resolve_unique_download_path(&dir, "archive.zip");
        assert_eq!(p1, dir.join("archive.zip"));
        std::fs::write(&p1, b"x").expect("write p1");

        let p2 = resolve_unique_download_path(&dir, "archive.zip");
        assert_eq!(p2, dir.join("archive (1).zip"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
