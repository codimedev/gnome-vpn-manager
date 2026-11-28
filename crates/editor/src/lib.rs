//! GTK4 editor plugin for NetworkManager / GNOME Settings.
//!
//! libnm `dlopen()`s the resulting `cdylib` and calls
//! `nm_vpn_editor_plugin_factory`. That symbol is exported from Rust (so the
//! linker cannot hide it) and delegates the GObject ABI work to `shim/shim.c`.
//! Everything user-visible is built with `gtk4` / `libadwaita` here.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use serde::Deserialize;

use nm_v2ray_core::{stable_id, Server};
use nm_v2ray_nm as nm;

#[repr(C)]
pub struct NMConnection {
    _private: [u8; 0],
}

#[repr(C)]
pub struct GError {
    _private: [u8; 0],
}

extern "C" {
    fn nmv2ray_shim_factory(error: *mut *mut GError) -> *mut c_void;
    fn nmv2ray_shim_emit_changed(editor: *mut c_void);
    fn nmv2ray_shim_set_vpn_data(
        connection: *mut NMConnection,
        key: *const c_char,
        value: *const c_char,
    ) -> c_int;
    fn nmv2ray_shim_get_vpn_data(connection: *mut NMConnection, key: *const c_char) -> *mut c_char;
    fn nmv2ray_shim_helper_servers(
        subscription_id: *const c_char,
        subscription_url: *const c_char,
        allow_refresh: c_int,
    ) -> *mut c_char;
    fn nmv2ray_shim_helper_probe(subscription_id: *const c_char) -> *mut c_char;
}

/// Symbol looked up by libnm via `g_module_symbol()`.
///
/// Defined in Rust on purpose: a symbol coming from a C static library linked
/// into a Rust `cdylib` may be hidden by `-Wl,--exclude-libs,ALL`.
///
/// # Safety
///
/// `error` must be null or a valid `GError**`. Called by libnm from the GTK
/// main thread after the module has been loaded.
#[no_mangle]
pub unsafe extern "C" fn nm_vpn_editor_plugin_factory(error: *mut *mut GError) -> *mut c_void {
    nmv2ray_shim_factory(error)
}

#[derive(Deserialize)]
struct CachedSubscription {
    servers: Vec<Server>,
}

#[derive(Deserialize)]
struct ProbeEntry {
    id: String,
    latency_ms: Option<u32>,
}

type RowList = Rc<RefCell<Vec<adw::ActionRow>>>;
type EntryList = Rc<RefCell<Vec<(Option<String>, String)>>>;
type ServerCache = Rc<RefCell<Vec<Server>>>;

/// Everything the server picker needs, shared through `Rc` because the dialog
/// closures are created before the editor state exists.
struct PickerCtx {
    root: gtk::Widget,
    preferred: adw::ActionRow,
    url: adw::EntryRow,
    preferred_id: Rc<RefCell<Option<String>>>,
    subscription_id: Option<String>,
    /// Loaded once when the editor opens, so the preferred server row can show
    /// its name instead of the raw id.
    servers: ServerCache,
    /// The `NMVpnEditor` GObject; used to notify gcc about the selection.
    editor_ptr: *mut c_void,
}

impl PickerCtx {
    fn current_subscription_id(&self) -> Option<String> {
        self.subscription_id.clone().or_else(|| {
            let url = self.url.text().trim().to_string();
            if url.is_empty() {
                None
            } else {
                Some(stable_id(&url))
            }
        })
    }

    fn current_url(&self) -> String {
        self.url.text().trim().to_string()
    }
}

struct EditorState {
    smart: adw::SwitchRow,
    picker: Rc<PickerCtx>,
}

impl EditorState {
    unsafe fn new(connection: *mut NMConnection, editor: *mut c_void) -> Self {
        let mode = get_vpn_data(connection, nm::keys::MODE);
        let preferred_value =
            get_vpn_data(connection, nm::keys::PREFERRED_SERVER).unwrap_or_default();
        let url_value = get_vpn_data(connection, nm::keys::SUBSCRIPTION_URL).unwrap_or_default();
        let subscription_id = get_vpn_data(connection, nm::keys::SUBSCRIPTION_ID);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 18);
        root.set_margin_top(18);
        root.set_margin_bottom(18);
        root.set_margin_start(18);
        root.set_margin_end(18);

        let connection_group = adw::PreferencesGroup::builder().title("Connection").build();

        let smart = adw::SwitchRow::builder()
            .name("nmv2ray-smart-connect")
            .title("Smart Connect")
            .subtitle("Measure all servers on every connection and pick the fastest one")
            .active(nm::Mode::parse(mode.as_deref()) == nm::Mode::Smart)
            .build();

        let preferred_id = Rc::new(RefCell::new(
            Some(preferred_value.clone()).filter(|value| !value.is_empty()),
        ));

        let preferred = adw::ActionRow::builder()
            .name("nmv2ray-preferred-server")
            .title("Preferred server")
            .subtitle(
                preferred_id
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| "Automatic (fastest)".to_string()),
            )
            .activatable(true)
            .build();
        preferred.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));

        connection_group.add(&smart);
        connection_group.add(&preferred);

        let subscription_group = adw::PreferencesGroup::builder()
            .title("Subscription")
            .build();

        let url = adw::EntryRow::new();
        url.set_title("Subscription URL");
        url.set_widget_name("nmv2ray-subscription-url");
        url.set_text(&url_value);
        url.set_tooltip_text(Some(
            "Stored in the connection profile. Leave it empty to keep the current value.",
        ));

        subscription_group.add(&url);

        root.append(&connection_group);
        root.append(&subscription_group);

        let picker = Rc::new(PickerCtx {
            root: root.clone().upcast(),
            preferred: preferred.clone(),
            url: url.clone(),
            preferred_id,
            subscription_id: subscription_id.filter(|value| !value.is_empty()),
            servers: Rc::new(RefCell::new(Vec::new())),
            editor_ptr: editor,
        });

        {
            let picker = Rc::clone(&picker);
            preferred.connect_activated(move |_| open_picker(&picker));
        }

        resolve_preferred_name(&picker);

        Self { smart, picker }
    }

    unsafe fn apply(&self, connection: *mut NMConnection) -> bool {
        let mode = if self.smart.is_active() {
            nm::Mode::Smart
        } else {
            nm::Mode::Manual
        };
        set_vpn_data(connection, nm::keys::MODE, mode.as_str());

        let preferred = self
            .picker
            .preferred_id
            .borrow()
            .clone()
            .unwrap_or_default();
        set_vpn_data(connection, nm::keys::PREFERRED_SERVER, &preferred);

        let url = self.picker.url.text().trim().to_string();
        if !url.is_empty() {
            set_vpn_data(connection, nm::keys::SUBSCRIPTION_URL, &url);
        }

        true
    }
}

fn notify_changed(editor: *mut c_void) {
    if !editor.is_null() {
        unsafe { nmv2ray_shim_emit_changed(editor) };
    }
}

fn call_helper_servers(subscription_id: &str, url: &str, allow_refresh: bool) -> Option<String> {
    let id = CString::new(subscription_id).ok()?;
    let url = CString::new(url).ok()?;
    unsafe {
        let raw = nmv2ray_shim_helper_servers(id.as_ptr(), url.as_ptr(), allow_refresh as c_int);
        take_c_string(raw)
    }
}

fn call_helper_probe(subscription_id: &str) -> Option<String> {
    let id = CString::new(subscription_id).ok()?;
    unsafe {
        let raw = nmv2ray_shim_helper_probe(id.as_ptr());
        take_c_string(raw)
    }
}

unsafe fn take_c_string(raw: *mut c_char) -> Option<String> {
    if raw.is_null() {
        return None;
    }
    let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
    glib::ffi::g_free(raw.cast());
    Some(text)
}

/// Runs a blocking helper call on a worker thread and delivers the result on the
/// GTK main thread (widgets are not `Send`, so a polling timeout is used).
fn run_helper_call<C, F>(call: C, on_done: F)
where
    C: FnOnce() -> Option<String> + Send + 'static,
    F: FnOnce(Option<String>) + 'static,
{
    let slot: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
    let worker_slot = Arc::clone(&slot);

    std::thread::spawn(move || {
        let result = call();
        if let Ok(mut guard) = worker_slot.lock() {
            *guard = Some(result);
        }
    });

    let mut on_done = Some(on_done);

    glib::timeout_add_local(Duration::from_millis(100), move || {
        let result = match slot.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => return glib::ControlFlow::Break,
        };

        let Some(result) = result else {
            return glib::ControlFlow::Continue;
        };

        if let Some(callback) = on_done.take() {
            callback(result);
        }

        glib::ControlFlow::Break
    });
}

/// Resolves the stored preferred server id to its display name without opening
/// the dialog. Uses the cache only: opening a profile must not hit the network.
fn resolve_preferred_name(picker: &Rc<PickerCtx>) {
    let Some(subscription_id) = picker.current_subscription_id() else {
        return;
    };
    let url = picker.current_url();
    let preferred = picker.preferred.clone();
    let preferred_id = Rc::clone(&picker.preferred_id);
    let servers = Rc::clone(&picker.servers);

    let id = subscription_id.clone();
    run_helper_call(
        move || call_helper_servers(&id, &url, false),
        move |json| {
            let Some(subscription) = json.and_then(parse_subscription) else {
                return;
            };
            *servers.borrow_mut() = subscription.servers.clone();

            if let Some(current) = preferred_id.borrow().as_deref() {
                if let Some(server) = subscription.servers.iter().find(|s| s.id == current) {
                    preferred.set_subtitle(&server.name);
                }
            }
        },
    );
}

fn parse_subscription(json: String) -> Option<CachedSubscription> {
    serde_json::from_str(&json).ok()
}

fn parse_probe(json: String) -> Option<Vec<ProbeEntry>> {
    serde_json::from_str(&json).ok()
}

fn server_subtitle(server: &Server, latency: Option<u32>, measuring: bool) -> String {
    let ping = match (latency, measuring) {
        (Some(ms), _) => format!("{ms} ms"),
        (None, true) => "… ms".to_string(),
        (None, false) => "n/a".to_string(),
    };
    format!(
        "{ping} · {} · {}:{}",
        server.protocol.as_str(),
        server.host,
        server.port
    )
}

/// Opens the server list dialog: cached rows first, then a fresh load and a
/// latency probe.
fn open_picker(picker: &Rc<PickerCtx>) {
    let dialog = adw::Dialog::new();
    dialog.set_title("Choose a server");
    dialog.set_content_width(480);
    dialog.set_content_height(540);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search servers"));
    search.set_margin_top(6);
    search.set_margin_bottom(6);
    search.set_margin_start(12);
    search.set_margin_end(12);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    list.set_margin_start(12);
    list.set_margin_end(12);
    list.set_margin_bottom(12);

    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&list)
        .build();

    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&search);
    content.append(&scrolled);
    toolbar.set_content(Some(&content));
    dialog.set_child(Some(&toolbar));

    let entries: EntryList = Rc::new(RefCell::new(Vec::new()));
    let rows: RowList = Rc::new(RefCell::new(Vec::new()));

    {
        let entries = Rc::clone(&entries);
        let dialog = dialog.clone();
        let preferred = picker.preferred.clone();
        let preferred_id = Rc::clone(&picker.preferred_id);
        let editor = picker.editor_ptr;
        list.connect_row_activated(move |_, row| {
            let index = row.index() as usize;
            let Some((id, name)) = entries.borrow().get(index).cloned() else {
                return;
            };
            *preferred_id.borrow_mut() = id;
            preferred.set_subtitle(&name);
            dialog.close();
            notify_changed(editor);
        });
    }

    {
        let rows = Rc::clone(&rows);
        search.connect_search_changed(move |entry| {
            let query = entry.text().to_lowercase();
            for row in rows.borrow().iter() {
                row.set_visible(query.is_empty() || row.title().to_lowercase().contains(&query));
            }
        });
    }

    let cached = picker.servers.borrow().clone();
    if cached.is_empty() {
        show_message(&list, &rows, "Loading servers…", "");
    } else {
        fill_rows(
            &list,
            &rows,
            &entries,
            &picker.preferred,
            &picker.preferred_id,
            &cached,
            None,
        );
    }

    dialog.present(Some(&picker.root));

    let Some(subscription_id) = picker.current_subscription_id() else {
        show_message(
            &list,
            &rows,
            "Set the subscription URL first",
            "Save the profile after entering the URL, then reopen this list.",
        );
        return;
    };

    // Fresh server list (may refresh the subscription), then latency probe.
    let url = picker.current_url();
    let list2 = list.clone();
    let rows2 = Rc::clone(&rows);
    let entries2 = Rc::clone(&entries);
    let preferred = picker.preferred.clone();
    let preferred_id = Rc::clone(&picker.preferred_id);
    let servers = Rc::clone(&picker.servers);
    let probe_id = subscription_id.clone();

    let load_id = subscription_id.clone();
    run_helper_call(
        move || call_helper_servers(&load_id, &url, true),
        move |json| {
            let Some(subscription) = json.and_then(parse_subscription) else {
                show_message(
                    &list2,
                    &rows2,
                    "Cannot load the server list",
                    "Check the subscription URL and that nm-v2ray-helper is running.",
                );
                return;
            };

            *servers.borrow_mut() = subscription.servers.clone();
            fill_rows(
                &list2,
                &rows2,
                &entries2,
                &preferred,
                &preferred_id,
                &subscription.servers,
                None,
            );

            let probe_list = list2.clone();
            let probe_rows = Rc::clone(&rows2);
            let probe_entries = Rc::clone(&entries2);
            let probe_servers = subscription.servers.clone();

            run_helper_call(
                move || call_helper_probe(&probe_id),
                move |json| {
                    let Some(results) = json.and_then(parse_probe) else {
                        return;
                    };
                    let latencies: HashMap<String, Option<u32>> = results
                        .into_iter()
                        .map(|entry| (entry.id, entry.latency_ms))
                        .collect();
                    apply_latencies(
                        &probe_list,
                        &probe_rows,
                        &probe_entries,
                        &probe_servers,
                        &latencies,
                    );
                },
            );
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn fill_rows(
    list: &gtk::ListBox,
    rows: &RowList,
    entries: &EntryList,
    preferred: &adw::ActionRow,
    preferred_id: &Rc<RefCell<Option<String>>>,
    servers: &[Server],
    latencies: Option<&HashMap<String, Option<u32>>>,
) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    rows.borrow_mut().clear();
    entries.borrow_mut().clear();

    let current = preferred_id.borrow().clone();

    let automatic = adw::ActionRow::builder()
        .title("Automatic (fastest)")
        .subtitle("Smart Connect measures every server on each connection")
        .activatable(true)
        .build();
    if current.is_none() {
        automatic.add_suffix(&gtk::Image::from_icon_name("object-select-symbolic"));
    }
    list.append(&automatic);
    rows.borrow_mut().push(automatic);
    entries
        .borrow_mut()
        .push((None, "Automatic (fastest)".to_string()));

    for server in servers {
        let latency = latencies.and_then(|map| map.get(&server.id).copied().flatten());
        let row = adw::ActionRow::builder()
            .title(&server.name)
            .subtitle(server_subtitle(server, latency, latencies.is_none()))
            .activatable(true)
            .build();
        if current.as_deref() == Some(server.id.as_str()) {
            row.add_suffix(&gtk::Image::from_icon_name("object-select-symbolic"));
            preferred.set_subtitle(&server.name);
        }
        list.append(&row);
        rows.borrow_mut().push(row);
        entries
            .borrow_mut()
            .push((Some(server.id.clone()), server.name.clone()));
    }
}

fn apply_latencies(
    _list: &gtk::ListBox,
    rows: &RowList,
    entries: &EntryList,
    servers: &[Server],
    latencies: &HashMap<String, Option<u32>>,
) {
    let rows = rows.borrow();
    let entries = entries.borrow();

    for (index, (id, _)) in entries.iter().enumerate() {
        let Some(id) = id else {
            continue;
        };
        let Some(server) = servers.iter().find(|server| &server.id == id) else {
            continue;
        };
        let Some(row) = rows.get(index) else {
            continue;
        };
        let latency = latencies.get(id).copied().flatten();
        row.set_subtitle(&server_subtitle(server, latency, false));
    }
}

fn show_message(list: &gtk::ListBox, rows: &RowList, title: &str, subtitle: &str) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    rows.borrow_mut().clear();

    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    row.set_activatable(false);
    list.append(&row);
    rows.borrow_mut().push(row);
}

unsafe fn get_vpn_data(connection: *mut NMConnection, key: &str) -> Option<String> {
    if connection.is_null() {
        return None;
    }
    let key = CString::new(key).ok()?;
    let value = nmv2ray_shim_get_vpn_data(connection, key.as_ptr());
    if value.is_null() {
        return None;
    }
    let result = CStr::from_ptr(value).to_string_lossy().into_owned();
    glib::ffi::g_free(value.cast());
    Some(result)
}

unsafe fn set_vpn_data(connection: *mut NMConnection, key: &str, value: &str) {
    if connection.is_null() {
        return;
    }
    let (Ok(key), Ok(value)) = (CString::new(key), CString::new(value)) else {
        return;
    };
    nmv2ray_shim_set_vpn_data(connection, key.as_ptr(), value.as_ptr());
}

/// Builds the editor state and its widget tree.
///
/// # Safety
///
/// `connection` must be a valid `NMConnection*` or null; `editor` is the
/// `NMVpnEditor` GObject that owns the widget.
#[no_mangle]
pub unsafe extern "C" fn nmv2ray_rust_editor_new(
    connection: *mut NMConnection,
    editor: *mut c_void,
) -> *mut c_void {
    catch_unwind(AssertUnwindSafe(|| {
        Box::into_raw(Box::new(EditorState::new(connection, editor))).cast()
    }))
    .unwrap_or(ptr::null_mut())
}

/// Returns the borrowed widget owned by the editor state.
///
/// # Safety
///
/// `handle` must come from `nmv2ray_rust_editor_new` and stay alive.
#[no_mangle]
pub unsafe extern "C" fn nmv2ray_rust_editor_widget(
    handle: *mut c_void,
) -> *mut gtk::ffi::GtkWidget {
    if handle.is_null() {
        return ptr::null_mut();
    }
    if let Some(state) = (handle as *const EditorState).as_ref() {
        use glib::translate::ToGlibPtr;
        return state.picker.root.to_glib_none().0;
    }
    ptr::null_mut()
}

/// Writes the UI state into the connection.
///
/// # Safety
///
/// `handle` must come from `nmv2ray_rust_editor_new`; `connection` must be a
/// valid `NMConnection*`.
#[no_mangle]
pub unsafe extern "C" fn nmv2ray_rust_editor_update(
    handle: *mut c_void,
    connection: *mut NMConnection,
    _error: *mut *mut GError,
) -> c_int {
    catch_unwind(AssertUnwindSafe(|| {
        match (handle as *const EditorState).as_ref() {
            Some(state) if !connection.is_null() && state.apply(connection) => 1,
            _ => 0,
        }
    }))
    .unwrap_or(0)
}

/// Frees the editor state.
///
/// # Safety
///
/// `handle` must come from `nmv2ray_rust_editor_new` and must not be used
/// afterwards.
#[no_mangle]
pub unsafe extern "C" fn nmv2ray_rust_editor_free(handle: *mut c_void) {
    if !handle.is_null() {
        drop(Box::from_raw(handle.cast::<EditorState>()));
    }
}
