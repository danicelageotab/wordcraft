//! The browser shell: the framework host (files, intake, clipboard, print, settings), the
//! unsaved-changes guard and the eframe web runner.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use craft::automation::control::ControlChannel;
use craft::host::{Files, Host, Wake};
use craft::platform::appearance::SystemReader;
use craft::platform::browser_files::BrowserFiles;
use craft::platform::clipboard::{Clipboard, ClipboardError, EventClipboard, Flavor, HTML, LateOffers, RTF, TEXT};
use craft::platform::open::{DroppedFile, FileIntake, IntakeSender};
use craft::print::spool::Spool;
use craft::settings::SharedSettings;
use craft::ui::InstallSpec;
use craft::ui::shell::embed;
use craft::window::system::NoWindows;
use wasm_bindgen::JsCast as _;
use wordcraft_engine::Session;
use wordcraft_ui_egui::prefs::Prefs;
use wordcraft_ui_egui::{Services, WordApp};

mod font_store;
mod recent_store;
mod recovery_store;
const CANVAS_ID: &str = "wordcraft_canvas";
const LOADING_ID: &str = "wordcraft_loading";

pub fn start() {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    wasm_bindgen_futures::spawn_local(async {
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            log::error!("no document");
            return;
        };
        let Some(canvas) = document.get_element_by_id(CANVAS_ID).and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok()) else {
            log::error!("missing <canvas id=\"{CANVAS_ID}\">");
            return;
        };
        // Host modes (`craft-web-host`): `?host=parent`, a same-origin page framing WordCraft, opens documents in
        // it and stores what it saves (`host`); unframed there is no parent, so that URL on its
        // own stays the normal app with downloads. `data-host="page"` on the canvas opts a page
        // in instead: it runs WordCraft in its own document and talks over DOM `CustomEvent`s
        // on the canvas (`host`). The host guards leaving the page, so this one doesn't.
        let bridge = crate::host::Bridge::detect(&canvas);
        let app_bridge = bridge.clone();
        let dirty = Rc::new(Cell::new(false));
        let mut options = eframe::WebOptions::default();
        if query().contains("webgl")
            && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) = &mut options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
        let canvas_el: web_sys::Element = canvas.clone().into();
        let result = eframe::WebRunner::new()
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    if let Some(rs) = &cc.wgpu_render_state {
                        log::info!("wordcraft-web: wgpu backend {:?}", rs.adapter.get_info().backend);
                    }
                    let ctx = cc.egui_ctx.clone();
                    // Fonts the user added on an earlier visit (#582); the app notices them arrive.
                    font_store::load_all(ctx.clone());

                    // The clipboard: the browser's `paste` event (and async clipboard reads for
                    // menu/button Paste) feeds `late_offers`. Our own frame counter advances in
                    // `raw_input_hook` right after `frame_input` (so Frame N's deferred `run_fired`
                    // commands in Frame N+1 still see Frame N's offer) and before `set_input`
                    // installs any new frame's arrival.
                    let frame_nr = Arc::new(AtomicU64::new(0));
                    let clock = Arc::clone(&frame_nr);
                    let copy_ctx = ctx.clone();
                    let event_clipboard = EventClipboard::new(move || clock.load(Ordering::Relaxed), move |flavors| copy_out(&copy_ctx, flavors))
                        .with_wake(waker(&ctx));
                    let web_paste = WebPaste::new(event_clipboard.late_offers());
                    let browser_focused = Rc::new(Cell::new(false));
                    if let Err(e) = listen_for_paste(web_paste.clone(), browser_focused.clone()) {
                        log::error!("browser paste listener is unavailable: {e}");
                    }
                    if let Err(e) = listen_for_shortcuts(canvas_el) {
                        log::error!("browser shortcut listener is unavailable: {e}");
                    }

                    // The browser's locale picks the new document's paper, the units and the
                    // decimal separator (#838).
                    let region = wordcraft_ui_egui::i18n::system_region();

                    // The stored interface language picks the fonts' script coverage, so the settings open first.
                    let (settings, report) = crate::prefs::open();
                    if report.has_problems() {
                        log::warn!("preferences: {report:?}");
                    }
                    let lang = wordcraft_ui_egui::i18n::Lang::from_pref(&settings.lock().get().language);
                    let spec = InstallSpec::new(craft::host::target::ShellInfo::current(), Arc::new(NoWindows))
                        .app_id("wordcraft")
                        .system(SystemReader::start(waker(&ctx)))
                        .clipboard(Clipboard::new(event_clipboard));
                    if let Err(e) = embed::install(&ctx, spec, &wordcraft_ui_egui::ui_fonts(lang)) {
                        log::error!("wordcraft-web: the UI runtime did not install: {e:?}");
                    }

                    // Files: the browser's pickers and downloads; a host page stores what is saved instead.
                    let browser = Arc::new(BrowserFiles::new(waker(&ctx)));
                    if app_bridge.is_none()
                        && let Err(e) = guard_unload(dirty.clone(), browser.clone())
                    {
                        log::error!("no unsaved-changes guard: {e}");
                    }
                    let files: Arc<dyn Files> =
                        if app_bridge.is_some() { Arc::new(crate::host::HostedFiles::new(browser.clone())) } else { browser.clone() };

                    let host = Arc::new(
                        Host::builder(wordcraft_ui_egui::APP)
                            .i18n(wordcraft_ui_egui::i18n::catalogs())
                            .files(files)
                            .settings(Arc::new(settings.clone()))
                            .lang(lang.craft_lang())
                            .build(),
                    );

                    let (intake, sender) = FileIntake::new(Wake::new(waker(&ctx)));

                    // In host mode the parent sends the document to edit; no sample meanwhile.
                    let sample = app_bridge.is_none() && query().contains("sample");
                    let doc = if sample { wordcraft_engine::sample::sample_document() } else { wordcraft_engine::blank_document(&region) };
                    let mut session = Session::new(doc);
                    session.system_region = region;
                    recovery_store::enable(&mut session, ctx.clone());
                    let flush_recovery = Rc::new(Cell::new(false));
                    install_recovery_flush(&flush_recovery, &ctx);
                    let messages = Rc::new(RefCell::new(Vec::new()));
                    let mut services = services(&host, ctx.clone(), dirty, messages.clone(), intake, web_paste.clone());
                    recent_store::connect(&mut services, ctx.clone());
                    services.reload_recent_keys = Some(Box::new(|| crate::prefs::open().0.lock().get().recent.iter().cloned().collect()));
                    if let Some(bridge) = &app_bridge {
                        bridge.connect(&mut services, ctx.clone());
                    }
                    let requests = crate::api::install(ctx.clone());
                    let mut app =
                        WordApp::new(session, services).with_host(host).with_settings(settings.clone()).with_control(ControlChannel::new(requests));
                    app.autosave = false;
                    app.tell_about_font_downloads();
                    // A region chosen in File › Options replaces the browser's for the first blank
                    // document too (#838).
                    if !sample && app.session.prefs.region.is_some() {
                        let doc = app.session.blank_document();
                        app.session.set_document(doc);
                    }
                    // No document to show: start on File › Home, as the desktop app does (#766).
                    if !sample {
                        app.start_screen();
                    }
                    // The host's name for the user signs this visit's work, but isn't stored as the
                    // browser's own preference, which a visit outside the host would restore.
                    let mut author = None;
                    if app_bridge.is_some()
                        && let Some(name) = query_param("author")
                    {
                        let own = app.session.author.clone();
                        crate::host::Bridge::set_author(&mut app, &name);
                        author = crate::prefs::HostAuthor::new(&app.session.author, &own);
                    }
                    Ok(Box::new(WebShell {
                        app,
                        sender,
                        messages,
                        settings,
                        author,
                        frame_nr,
                        focused: browser_focused,
                        clear_pending_paste: web_paste.clear_pending,
                        flush_recovery,
                    }))
                }),
            )
            .await;
        // Ready only once the runner is up: starting can still fail after the app is made.
        if let Some(bridge) = &bridge {
            match &result {
                Ok(()) => bridge.post_ready(),
                Err(e) => bridge.post_failed(&format!("{e:?}")),
            }
        }
        if let Some(el) = document.get_element_by_id(LOADING_ID) {
            match result {
                Ok(()) => el.remove(),
                Err(e) => el.set_inner_html(&format!("<p>WordCraft failed to start: {e:?}</p><p>A browser with WebGPU or WebGL2 is required.</p>")),
            }
        }
    });
}

fn query() -> String {
    web_sys::window().and_then(|w| w.location().search().ok()).unwrap_or_default()
}

fn query_param(key: &str) -> Option<String> {
    web_sys::UrlSearchParams::new_with_str(&query()).ok()?.get(key)
}

/// A wake that asks `ctx` for a frame; callable from any task.
fn waker(ctx: &egui::Context) -> impl Fn() + Send + Sync + Clone + 'static {
    let ctx = ctx.clone();
    move || ctx.request_repaint()
}

/// The clipboard's copy path: eframe's own text copy is the browser's only write.
fn copy_out(ctx: &egui::Context, flavors: &[Flavor]) -> Result<usize, ClipboardError> {
    let (index, text) = flavors.iter().enumerate().find(|(_, f)| f.mime == TEXT).ok_or(ClipboardError::NoFormat)?;
    ctx.copy_text(String::from_utf8_lossy(&text.data).into_owned());
    Ok(index)
}

/// Wraps the app to read dropped files asynchronously (browsers can't read them synchronously)
/// and feed them through the intake.
struct WebShell {
    app: WordApp,
    sender: IntakeSender,
    messages: Rc<RefCell<Vec<String>>>,
    settings: SharedSettings<Prefs>,
    /// Set when a host page named the user: its name is not kept in the stored preferences.
    author: Option<crate::prefs::HostAuthor>,
    /// Pass clock shared with [`EventClipboard`]: advances once per frame between `frame_input`
    /// and `set_input`.
    frame_nr: Arc<AtomicU64>,
    /// Whether the WordCraft canvas/runner currently has browser focus (`raw.focused`), used to
    /// keep `document` `paste` events from leaking pastes into host-page inputs in `data-host="page"` mode.
    focused: Rc<Cell<bool>>,
    /// Set when an async `read_clipboard` completes without offering any flavors or a DOM paste
    /// supersedes it, so a stale `pending_paste_command` does not run on a later paste.
    clear_pending_paste: Rc<Cell<bool>>,
    /// Set on `visibilitychange` (hidden) / `pagehide` / `beforeunload` so the next frame flushes
    /// any unsaved recovery snapshot to IndexedDB immediately.
    flush_recovery: Rc<Cell<bool>>,
}

impl eframe::App for WebShell {
    /// Runs one browser frame: forwards queued host messages to the status bar, advances the app,
    /// then ticks the settings store, which writes changed preferences to browser storage at once
    /// (a reload or closed tab never runs an exit path). The browser has no window-close path.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.clear_pending_paste.replace(false) {
            self.app.clear_pending_paste();
        }
        if self.flush_recovery.replace(false) {
            self.app.session.flush_recovery_now();
        }
        let msgs = std::mem::take(&mut *self.messages.borrow_mut());
        for msg in msgs {
            self.app.status(msg);
        }
        self.app.logic(ctx);
        if let Some(author) = &self.author {
            author.keep_own_author(&self.settings);
        }
        self.settings.lock().tick(web_time::Instant::now());
    }

    /// Takes the browser's dropped files once per frame, before any pass, and spawns asynchronous
    /// byte reads into the intake (browsers can't read them synchronously); then hands the runtime's
    /// output to the app and gives the coming passes the app's input.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.focused.set(raw.focused);
        if self.clear_pending_paste.replace(false) {
            self.app.clear_pending_paste();
        }
        for f in std::mem::take(&mut raw.dropped_files) {
            let sender = self.sender.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let name = f.path().file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "dropped".into());
                match f.bytes_async().await {
                    Ok(bytes) => {
                        let file = DroppedFile { path: None, name, bytes: Some(Arc::from(bytes)) };
                        sender.dropped(vec![file]);
                    }
                    Err(e) => log::error!("couldn't read dropped file {name}: {e}"),
                }
            });
        }
        let has_paste_event = raw.events.iter().any(|e| matches!(e, egui::Event::Paste(_) | egui::Event::PasteImage(_)));
        self.app.note_paste_event(has_paste_event);
        let frame_nr = &self.frame_nr;
        embed::before_input(ctx, |out| {
            let input = self.app.frame_input(out);
            frame_nr.fetch_add(1, Ordering::Relaxed);
            input
        });
    }

    /// Draws the app.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // No `embed::before_ui`: it fits and routes a native window, and the page's canvas is neither.
        self.app.ui(ui);
    }
}

/// Shared browser-clipboard state coordinated between the DOM `paste` listener, async
/// `navigator.clipboard` reads, and [`WebShell`].
#[derive(Clone)]
struct WebPaste {
    late: LateOffers,
    paste_gen: Rc<Cell<u64>>,
    clear_pending: Rc<Cell<bool>>,
}

impl WebPaste {
    fn new(late: LateOffers) -> Self {
        Self { late, paste_gen: Rc::new(Cell::new(0)), clear_pending: Rc::new(Cell::new(false)) }
    }

    fn next_gen(&self) -> u64 {
        let next = self.paste_gen.get().wrapping_add(1);
        self.paste_gen.set(next);
        next
    }

    fn is_current(&self, generation: u64) -> bool {
        self.paste_gen.get() == generation
    }
}

/// Largest picture pasted from the browser's clipboard (as `insert.picture` allows).
const MAX_PASTED_BYTES: f64 = (200u32 << 20) as f64;
/// Most pictures one paste inserts.
const MAX_PASTED_PICTURES: u32 = 20;

fn plain_text_flavor(text: String) -> Flavor {
    let bytes = if text.contains("\r\n") { text.replace("\r\n", "\n").into_bytes() } else { text.into_bytes() };
    Flavor::new(TEXT, bytes)
}

/// Captures the browser's `paste` event for every paste flavor WordCraft understands: plain text,
/// HTML, RTF (synchronously from `clipboardData`, bounded by [`wordcraft_engine::cmd::paste::MAX_PASTE_BYTES`]),
/// and image-only pastes such as screenshots or Copy Image (#45, #1349). eframe's own paste
/// handler only reads `text/plain` and drops `text/html` / `text/rtf`, so offering all flavors
/// here lets `EventClipboard` preserve rich formatting from email, Google Docs, and web pages
/// while keeping internal copy ownership (`holds_ours`) accurate.
fn listen_for_paste(paste: WebPaste, focused: Rc<Cell<bool>>) -> Result<(), String> {
    let document = web_sys::window().and_then(|w| w.document()).ok_or("no document")?;
    let on_paste = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(move |e: web_sys::ClipboardEvent| {
        if !focused.get() {
            return;
        }
        // Invalidate any in-flight async `read_browser_clipboard` and clear any pending button paste.
        let my_gen = paste.next_gen();
        paste.clear_pending.set(true);
        // The target is always eframe's hidden text input while the page has focus; the app decides (#1349).
        let Some(data) = e.clipboard_data() else { return };
        let max = wordcraft_engine::cmd::paste::MAX_PASTE_BYTES;
        let plain = data.get_data("text/plain").ok().filter(|s| !s.is_empty()).or_else(|| data.get_data("text").ok().filter(|s| !s.is_empty()));
        let html = data.get_data("text/html").ok().filter(|s| !s.trim().is_empty());
        let rtf = data.get_data("text/rtf").ok().filter(|s| !s.trim().is_empty());
        let files = data.files();
        let has_image_file = files
            .as_ref()
            .is_some_and(|files| (0..files.length().min(MAX_PASTED_PICTURES)).filter_map(|i| files.get(i)).any(|f| f.type_().starts_with("image/")));
        let has_text_data = plain.is_some() || (!has_image_file && (html.is_some() || rtf.is_some()));
        if has_text_data {
            let mut flavors = Vec::new();
            if let Some(plain) = plain
                && plain.len() <= max
            {
                flavors.push(plain_text_flavor(plain));
            }
            if let Some(html) = html
                && html.len() <= max
            {
                flavors.push(Flavor::new(HTML, html.into_bytes()));
            }
            if let Some(rtf) = rtf
                && rtf.len() <= max
            {
                flavors.push(Flavor::new(RTF, rtf.into_bytes()));
            }
            if !flavors.is_empty() {
                paste.late.offer(flavors);
            }
            return;
        }
        let Some(files) = files else { return };
        spawn_pasted_image_files(&files, &paste, my_gen);
    });
    document.add_event_listener_with_callback("paste", on_paste.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    // The listener lives as long as the page.
    on_paste.forget();
    Ok(())
}

/// Returns `true` when `el` is WordCraft's `<canvas>` or `eframe`'s hidden sibling `TextAgent`
/// `<input>`, never an unrelated host-page `<input>`, `<textarea>`, `<select>`, or
/// `[contenteditable]` control.
fn is_wordcraft_dom_element(canvas_el: &web_sys::Element, el: &web_sys::Element) -> bool {
    if el == canvas_el {
        return true;
    }
    if canvas_el.next_element_sibling().as_ref() != Some(el) {
        return false;
    }
    let tag_name = el.tag_name();
    let input_type = el.get_attribute("type");
    let autocapitalize = el.get_attribute("autocapitalize");
    let html_el = el.dyn_ref::<web_sys::HtmlElement>();
    let is_content_editable = html_el.is_some_and(web_sys::HtmlElement::is_content_editable);
    let style = html_el.map(web_sys::HtmlElement::style);
    let pointer_events = style.as_ref().and_then(|s| s.get_property_value("pointer-events").ok());
    let opacity = style.as_ref().and_then(|s| s.get_property_value("opacity").ok());
    crate::shortcuts::is_wordcraft_focus_element(crate::shortcuts::FocusElement {
        is_canvas: false,
        is_canvas_next_sibling: true,
        tag_name: &tag_name,
        input_type: input_type.as_deref(),
        autocapitalize: autocapitalize.as_deref(),
        pointer_events: pointer_events.as_deref(),
        opacity: opacity.as_deref(),
        is_content_editable,
    })
}

/// Prevents the browser's own Find bar and History shortcuts while WordCraft owns live DOM focus so
/// `Ctrl+F` / `Cmd+F`, `Ctrl+G` / `Cmd+G`, `F3`, and `Ctrl+H` reach eframe and WordCraft instead
/// of opening Chrome's Find in page or History. Registered in capture phase on `document` because
/// eframe stops propagation on the canvas and its hidden text input.
fn listen_for_shortcuts(canvas_el: web_sys::Element) -> Result<(), String> {
    let document = web_sys::window().and_then(|w| w.document()).ok_or("no document")?;
    let doc = document.clone();
    let on_keydown = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |e: web_sys::KeyboardEvent| {
        if e.default_prevented() || doc.hidden() {
            return;
        }
        let active_el = doc.active_element();
        let target_el = e.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok());
        let owned = match (active_el.as_ref(), target_el.as_ref()) {
            (Some(active), Some(target)) if active == target => is_wordcraft_dom_element(&canvas_el, active),
            (Some(active), Some(target)) => is_wordcraft_dom_element(&canvas_el, active) && is_wordcraft_dom_element(&canvas_el, target),
            _ => false,
        };
        if !owned {
            return;
        }
        let key = e.key();
        let code = e.code();
        let ev = crate::shortcuts::BrowserKey {
            key: &key,
            code: &code,
            ctrl: e.ctrl_key(),
            meta: e.meta_key(),
            alt: e.alt_key(),
            shift: e.shift_key(),
            composing: e.is_composing(),
        };
        if crate::shortcuts::should_prevent_browser_default(ev) {
            e.prevent_default();
        }
    });
    document.add_event_listener_with_callback_and_bool("keydown", on_keydown.as_ref().unchecked_ref(), true).map_err(|e| format!("{e:?}"))?;
    // The listener lives as long as the page.
    on_keydown.forget();
    Ok(())
}

fn spawn_pasted_image_files(files: &web_sys::FileList, paste: &WebPaste, my_gen: u64) {
    for i in 0..files.length().min(MAX_PASTED_PICTURES) {
        let Some(file) = files.get(i) else { continue };
        if !file.type_().starts_with("image/") {
            continue;
        }
        if file.size() > MAX_PASTED_BYTES {
            log::warn!("pasted picture is larger than 200 MB; not inserted");
            continue;
        }
        let paste = paste.clone();
        let mime = file.type_();
        wasm_bindgen_futures::spawn_local(async move {
            match wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await {
                Ok(buf) => {
                    if !paste.is_current(my_gen) {
                        return;
                    }
                    let bytes = js_sys::Uint8Array::new(&buf).to_vec();
                    paste.late.offer(vec![Flavor::new(mime, bytes)]);
                }
                Err(e) => log::error!("couldn't read the pasted picture: {e:?}"),
            }
        });
    }
}

async fn read_clipboard_item_text(item: &web_sys::ClipboardItem, mime: &str, max: usize) -> Option<String> {
    let blob = wasm_bindgen_futures::JsFuture::from(item.get_type(mime)).await.ok()?.dyn_into::<web_sys::Blob>().ok()?;
    if blob.size() > max as f64 {
        return None;
    }
    let text = wasm_bindgen_futures::JsFuture::from(blob.text()).await.ok()?.as_string()?;
    let keep = if mime == "text/plain" { !text.is_empty() } else { !text.trim().is_empty() };
    (keep && text.len() <= max).then_some(text)
}

async fn read_clipboard_item(item: &web_sys::ClipboardItem, max: usize) -> Vec<Flavor> {
    let types: Vec<String> = item.types().iter().filter_map(|v| v.as_string()).collect();
    let mut flavors = Vec::new();
    let mut has_plain = false;
    for (mime, flavor_mime) in [("text/plain", TEXT), ("text/html", HTML), ("text/rtf", RTF)] {
        if !types.iter().any(|t| t == mime) {
            continue;
        }
        let Some(text) = read_clipboard_item_text(item, mime, max).await else { continue };
        if mime == "text/plain" {
            has_plain = true;
            flavors.push(plain_text_flavor(text));
        } else {
            flavors.push(Flavor::new(flavor_mime, text.into_bytes()));
        }
    }
    if !has_plain
        && let Some(img_mime) = types.iter().find(|t| t.as_str() == "image/png").or_else(|| types.iter().find(|t| t.starts_with("image/")))
        && let Ok(blob_val) = wasm_bindgen_futures::JsFuture::from(item.get_type(img_mime)).await
        && let Ok(blob) = blob_val.dyn_into::<web_sys::Blob>()
        && blob.size() <= MAX_PASTED_BYTES
        && let Ok(buf) = wasm_bindgen_futures::JsFuture::from(blob.array_buffer()).await
    {
        let bytes = js_sys::Uint8Array::new(&buf).to_vec();
        return vec![Flavor::new(img_mime.clone(), bytes)];
    }
    flavors
}

/// Reads the browser clipboard asynchronously when the user invokes Paste from the ribbon or
/// context menu (outside a DOM `paste` event). Tries `navigator.clipboard.read()` first to capture
/// rich HTML/RTF/images alongside plain text, falling back to `readText()`.
fn read_browser_clipboard(paste: WebPaste, ctx: egui::Context, messages: Rc<RefCell<Vec<String>>>) {
    let my_gen = paste.next_gen();
    paste.clear_pending.set(false);
    wasm_bindgen_futures::spawn_local(async move {
        let Some(window) = web_sys::window() else {
            if paste.is_current(my_gen) {
                paste.clear_pending.set(true);
            }
            return;
        };
        let clipboard = window.navigator().clipboard();
        if clipboard.is_undefined() || clipboard.is_null() {
            if paste.is_current(my_gen) {
                paste.clear_pending.set(true);
                messages.borrow_mut().push("Browser clipboard access is unavailable. Use Ctrl+V or ⌘V to paste.".to_string());
                ctx.request_repaint();
            }
            return;
        }
        let max = wordcraft_engine::cmd::paste::MAX_PASTE_BYTES;
        let mut flavors = Vec::new();
        let mut read_ok = false;
        let has_read = js_sys::Reflect::get(&clipboard, &"read".into()).ok().is_some_and(|f| f.is_function());
        let has_read_text = js_sys::Reflect::get(&clipboard, &"readText".into()).ok().is_some_and(|f| f.is_function());

        if has_read && let Ok(items_val) = wasm_bindgen_futures::JsFuture::from(clipboard.read()).await {
            read_ok = true;
            let items = js_sys::Array::from(&items_val);
            if let Ok(item) = items.get(0).dyn_into::<web_sys::ClipboardItem>() {
                flavors = read_clipboard_item(&item, max).await;
            }
        } else if has_read_text && let Ok(text_val) = wasm_bindgen_futures::JsFuture::from(clipboard.read_text()).await {
            read_ok = true;
            if let Some(text) = text_val.as_string()
                && !text.is_empty()
                && text.len() <= max
            {
                flavors.push(plain_text_flavor(text));
            }
        }

        if !paste.is_current(my_gen) {
            return;
        }
        if !flavors.is_empty() {
            paste.late.offer(flavors);
        } else {
            paste.clear_pending.set(true);
            let msg = if read_ok {
                "the clipboard is empty".to_string()
            } else {
                "Browser clipboard access was denied. Use Ctrl+V or ⌘V to paste.".to_string()
            };
            messages.borrow_mut().push(msg);
            ctx.request_repaint();
        }
    });
}

/// `dirty` is the flag the `beforeunload` guard reads ([`guard_unload`]).
fn services(
    host: &Host,
    ctx: egui::Context,
    dirty: Rc<Cell<bool>>,
    messages: Rc<RefCell<Vec<String>>>,
    intake: FileIntake,
    paste: WebPaste,
) -> Services {
    let font_ctx = ctx.clone();
    let font_messages = messages.clone();
    Services {
        print: Some(Spool::new(host.jobs_shared().clone())),
        intake: Some(intake),
        on_dirty: Some(Box::new(move |d| dirty.set(d))),
        store_font: Some(Box::new(font_store::store)),
        forget_font: Some(Box::new(font_store::forget)),
        load_system_fonts: Some(Box::new(move || {
            load_system_fonts(font_ctx.clone(), font_messages.clone());
        })),
        read_clipboard: Some(Box::new(move || {
            read_browser_clipboard(paste.clone(), ctx.clone(), messages.clone());
        })),
        ..Default::default()
    }
}

/// Most local fonts one Load System Installed Fonts installs (a designer's machine has thousands).
const MAX_SYSTEM_FONTS: usize = 500;
/// Most font bytes one Load System Installed Fonts reads into memory (wasm memory is small).
const MAX_SYSTEM_FONT_BYTES: usize = 256 << 20;
/// Most local fonts looked at, installed or not (already available, unreadable, too big).
const MAX_SYSTEM_FONTS_TRIED: u32 = 4000;

/// Query the browser's Local Font Access API (`window.queryLocalFonts()`) and install the faces
/// into the global font database, up to [`MAX_SYSTEM_FONTS`] faces and [`MAX_SYSTEM_FONT_BYTES`].
fn load_system_fonts(ctx: egui::Context, messages: Rc<RefCell<Vec<String>>>) {
    wasm_bindgen_futures::spawn_local(async move {
        let Some(window) = web_sys::window() else {
            return;
        };
        let query_fn = match js_sys::Reflect::get(&window, &wasm_bindgen::JsValue::from_str("queryLocalFonts")) {
            Ok(val) if val.is_function() => js_sys::Function::from(val),
            _ => {
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access is not supported by your browser.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let fonts_promise = match query_fn.call0(&window) {
            Ok(p) => js_sys::Promise::from(p),
            Err(e) => {
                log::warn!("queryLocalFonts call failed: {e:?}");
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access was denied.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let fonts_val = match wasm_bindgen_futures::JsFuture::from(fonts_promise).await {
            Ok(val) => val,
            Err(e) => {
                log::warn!("queryLocalFonts promise rejected: {e:?}");
                messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("Local font access was denied.").to_string());
                ctx.request_repaint();
                return;
            }
        };
        let font_list = js_sys::Array::from(&fonts_val);
        let len = font_list.length();
        let mut loaded = 0usize;
        let mut total_bytes = 0usize;
        for i in 0..len.min(MAX_SYSTEM_FONTS_TRIED) {
            if loaded >= MAX_SYSTEM_FONTS || total_bytes >= MAX_SYSTEM_FONT_BYTES {
                log::warn!("local fonts: stopped after {loaded} fonts ({total_bytes} bytes)");
                break;
            }
            let font_data = font_list.get(i);
            let Ok(blob_fn) = js_sys::Reflect::get(&font_data, &wasm_bindgen::JsValue::from_str("blob")) else {
                continue;
            };
            if !blob_fn.is_function() {
                continue;
            }
            let Ok(blob_val) = js_sys::Function::from(blob_fn).call0(&font_data) else {
                continue;
            };
            let Ok(blob_js) = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::from(blob_val)).await else {
                continue;
            };
            let Ok(blob) = blob_js.dyn_into::<web_sys::Blob>() else {
                continue;
            };
            // Skip a face too big on its own or for what is left of the budget, before reading it.
            let size = blob.size().clamp(0.0, usize::MAX as f64) as usize;
            if size > wordcraft_fonts::MAX_FONT_FILE_BYTES || total_bytes.saturating_add(size) > MAX_SYSTEM_FONT_BYTES {
                continue;
            }
            let Ok(array_buffer) = wasm_bindgen_futures::JsFuture::from(blob.array_buffer()).await else {
                continue;
            };
            let bytes = js_sys::Uint8Array::new(&array_buffer).to_vec();
            if bytes.len() > wordcraft_fonts::MAX_FONT_FILE_BYTES {
                continue;
            }
            total_bytes = total_bytes.saturating_add(bytes.len());
            let ps_name = js_sys::Reflect::get(&font_data, &wasm_bindgen::JsValue::from_str("postscriptName"))
                .ok()
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| format!("local-font-{i}"));
            let name = format!("{ps_name}.ttf");
            match wordcraft_fonts::FontDb::global().install_font(&name, &bytes) {
                Ok(_) => loaded += 1,
                Err(wordcraft_fonts::UserFontError::AlreadyAvailable(_)) => {}
                Err(e) => log::warn!("local font {name} skipped: {e}"),
            }
        }
        if loaded > 0 {
            let msg = wordcraft_ui_egui::i18n::fmt(wordcraft_ui_egui::i18n::t("Loaded {count} system fonts."), &[("count", &loaded.to_string())]);
            messages.borrow_mut().push(msg);
        } else {
            messages.borrow_mut().push(wordcraft_ui_egui::i18n::t("All system fonts are already available.").to_string());
        }
        ctx.request_repaint();
    });
}

/// Closing, reloading or leaving the tab with unsaved changes asks first. Browsers show their own
/// confirmation (a page can only ask for it), so there is no Save button: Cancel, then File › Save.
fn guard_unload(dirty: Rc<Cell<bool>>, files: Arc<BrowserFiles>) -> Result<(), String> {
    let window = web_sys::window().ok_or("no window")?;
    let on_unload = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(move |e: web_sys::BeforeUnloadEvent| {
        // A save still in the browser's picker hasn't written anything yet.
        if dirty.get() || files.pending_pick().is_some() {
            e.prevent_default();
            // Older browsers ask only when `returnValue` is set.
            e.set_return_value("unsaved changes");
        }
    });
    window.add_event_listener_with_callback("beforeunload", on_unload.as_ref().unchecked_ref()).map_err(|e| format!("{e:?}"))?;
    // The listener lives as long as the page.
    on_unload.forget();
    Ok(())
}

/// Ask the browser runner to flush any pending recovery snapshot when the tab hides or unloads.
fn install_recovery_flush(flag: &Rc<Cell<bool>>, ctx: &egui::Context) {
    let Some(window) = web_sys::window() else { return };
    let register = |target: &web_sys::EventTarget, event: &str, only_hidden: bool| {
        let flag = Rc::clone(flag);
        let ctx = ctx.clone();
        let cb = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(move |_e: web_sys::Event| {
            if only_hidden
                && let Some(doc) = web_sys::window().and_then(|w| w.document())
                && doc.visibility_state() != web_sys::VisibilityState::Hidden
            {
                return;
            }
            flag.set(true);
            ctx.request_repaint();
        });
        let _ = target.add_event_listener_with_callback(event, cb.as_ref().unchecked_ref());
        cb.forget();
    };
    if let Some(doc) = window.document() {
        register(doc.as_ref(), "visibilitychange", true);
    }
    register(window.as_ref(), "pagehide", false);
    register(window.as_ref(), "beforeunload", false);
}
