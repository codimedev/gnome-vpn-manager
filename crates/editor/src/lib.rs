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
use gtk::gio;
use gtk::glib;
use serde::Deserialize;

use nm_v2ray_core::{stable_id, Server};
use nm_v2ray_nm as nm;

mod countries;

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
    geoip_bypass: adw::SwitchRow,
    geoip_countries: Rc<RefCell<Vec<String>>>,
    direct_apps: Rc<RefCell<Vec<String>>>,
    picker: Rc<PickerCtx>,
}

/// One installed desktop application, reduced to what the picker needs.
struct AppEntry {
    executable: String,
    name: String,
    icon: Option<gio::Icon>,
}

/// GUI applications are the only ones worth listing; wrappers would collapse
/// every Flatpak/Snap entry into a single meaningless row.
const IGNORED_EXECUTABLES: &[&str] = &["flatpak", "snap", "bwrap", "env", "sh", "bash"];

fn installed_apps() -> Vec<AppEntry> {
    let mut apps: Vec<AppEntry> = gio::AppInfo::all()
        .into_iter()
        .filter(|app| app.should_show())
        .filter_map(|app| {
            let executable = app.executable()?;
            let executable = executable.file_name()?.to_string_lossy().to_string();
            if executable.is_empty() || IGNORED_EXECUTABLES.contains(&executable.as_str()) {
                return None;
            }
            Some(AppEntry {
                executable,
                name: app.display_name().to_string(),
                icon: app.icon(),
            })
        })
        .collect();

    apps.sort_by_key(|app| app.name.to_lowercase());

    let mut seen = std::collections::HashSet::new();
    apps.retain(|app| seen.insert(app.executable.clone()));
    apps
}

fn apps_label(selected: &[String], apps: &[AppEntry]) -> String {
    match selected.len() {
        0 => "Not selected".to_string(),
        1..=3 => selected
            .iter()
            .map(|executable| {
                apps.iter()
                    .find(|app| &app.executable == executable)
                    .map(|app| app.name.clone())
                    .unwrap_or_else(|| executable.clone())
            })
            .collect::<Vec<_>>()
            .join(", "),
        count => format!("{count} applications"),
    }
}

/// `geoip-country` stores a comma-separated list; keep it normalised and
/// deduplicated so the picker and the profile agree on the selection.
fn parse_country_codes(value: &str) -> Vec<String> {
    let mut codes: Vec<String> = Vec::new();
    for item in value.split(',') {
        let code = item.trim().to_ascii_lowercase();
        if !code.is_empty() && !codes.contains(&code) {
            codes.push(code);
        }
    }
    codes
}

/// `direct-apps` stores executable names; order is preserved and duplicates
/// are dropped.
fn parse_apps(value: &str) -> Vec<String> {
    let mut apps: Vec<String> = Vec::new();
    for item in value.split(',') {
        let app = item.trim();
        if !app.is_empty() && !apps.iter().any(|existing| existing == app) {
            apps.push(app.to_string());
        }
    }
    apps
}

impl EditorState {
    unsafe fn new(connection: *mut NMConnection, editor: *mut c_void) -> Self {
        let mode = get_vpn_data(connection, nm::keys::MODE);
        let preferred_value =
            get_vpn_data(connection, nm::keys::PREFERRED_SERVER).unwrap_or_default();
        let url_value = get_vpn_data(connection, nm::keys::SUBSCRIPTION_URL).unwrap_or_default();
        let subscription_id = get_vpn_data(connection, nm::keys::SUBSCRIPTION_ID);
        let geoip_bypass =
            nm::parse_bool(get_vpn_data(connection, nm::keys::GEOIP_BYPASS).as_deref());
        let geoip_countries = Rc::new(RefCell::new(parse_country_codes(
            &get_vpn_data(connection, nm::keys::GEOIP_COUNTRY).unwrap_or_default(),
        )));
        let direct_apps = Rc::new(RefCell::new(parse_apps(
            &get_vpn_data(connection, nm::keys::DIRECT_APPS).unwrap_or_default(),
        )));
        let apps = Rc::new(installed_apps());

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

        let routing_group = adw::PreferencesGroup::builder().title("Routing").build();

        let geoip_bypass_row = adw::SwitchRow::builder()
            .name("nmv2ray-geoip-bypass")
            .title("Bypass VPN for selected countries")
            .subtitle("Send traffic to the chosen countries outside the tunnel")
            .active(geoip_bypass)
            .build();

        let geoip_country_row = adw::ActionRow::builder()
            .name("nmv2ray-geoip-country")
            .title("Countries")
            .subtitle(countries::label_many(&geoip_countries.borrow()))
            .activatable(true)
            .build();
        geoip_country_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        geoip_country_row.set_sensitive(geoip_bypass);

        routing_group.add(&geoip_bypass_row);
        routing_group.add(&geoip_country_row);

        let apps_row = adw::ActionRow::builder()
            .name("nmv2ray-direct-apps")
            .title("Applications")
            .subtitle(apps_label(&direct_apps.borrow(), &apps))
            .activatable(true)
            .build();
        apps_row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        routing_group.add(&apps_row);

        {
            // Keep the picker meaningful: default to a common country when the
            // switch is turned on and nothing has been chosen yet.
            let country = geoip_country_row.clone();
            let country_codes = Rc::clone(&geoip_countries);
            geoip_bypass_row.connect_active_notify(move |row| {
                let active = row.is_active();
                country.set_sensitive(active);
                if active && country_codes.borrow().is_empty() {
                    *country_codes.borrow_mut() = vec!["ru".to_string()];
                    country.set_subtitle(&countries::label_many(&country_codes.borrow()));
                }
            });
        }

        root.append(&subscription_group);
        root.append(&connection_group);
        root.append(&routing_group);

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

        {
            let picker = Rc::clone(&picker);
            let country = geoip_country_row.clone();
            let country_codes = Rc::clone(&geoip_countries);
            geoip_country_row.connect_activated(move |_| {
                open_country_picker(&picker, &country, &country_codes);
            });
        }

        {
            let picker = Rc::clone(&picker);
            let summary = apps_row.clone();
            let selected = Rc::clone(&direct_apps);
            let apps = Rc::clone(&apps);
            apps_row.connect_activated(move |_| {
                open_app_picker(&picker, &summary, &selected, &apps);
            });
        }

        resolve_preferred_name(&picker);

        Self {
            smart,
            geoip_bypass: geoip_bypass_row,
            geoip_countries,
            direct_apps,
            picker,
        }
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

        set_vpn_data(
            connection,
            nm::keys::GEOIP_BYPASS,
            if self.geoip_bypass.is_active() {
                "true"
            } else {
                "false"
            },
        );

        let country = self.geoip_countries.borrow().join(",");
        set_vpn_data(connection, nm::keys::GEOIP_COUNTRY, &country);

        let apps = self.direct_apps.borrow().join(",");
        set_vpn_data(connection, nm::keys::DIRECT_APPS, &apps);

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

#[derive(Clone)]
struct CountryEntry {
    code: String,
    row: adw::ActionRow,
    check: gtk::Image,
}

/// Opens the country dialog: a searchable, multi-select list of ISO 3166-1
/// countries. Rows toggle in place; the summary row updates immediately.
fn open_country_picker(
    picker: &Rc<PickerCtx>,
    summary: &adw::ActionRow,
    selected: &Rc<RefCell<Vec<String>>>,
) {
    let dialog = adw::Dialog::new();
    dialog.set_title("Choose countries");
    dialog.set_content_width(420);
    dialog.set_content_height(520);

    let header = adw::HeaderBar::new();
    let done = gtk::Button::with_label("Done");
    header.pack_end(&done);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search countries"));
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

    let entries: Rc<RefCell<Vec<CountryEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let current = selected.borrow().clone();

    for (code, name) in countries::COUNTRIES {
        let item = adw::ActionRow::builder()
            .title(*name)
            .subtitle(code.to_ascii_uppercase())
            .activatable(true)
            .build();
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.set_visible(current.iter().any(|selected| selected.as_str() == *code));
        item.add_suffix(&check);
        list.append(&item);
        entries.borrow_mut().push(CountryEntry {
            code: (*code).to_string(),
            row: item,
            check,
        });
    }

    {
        let entries = Rc::clone(&entries);
        let summary = summary.clone();
        let selected = Rc::clone(selected);
        let editor = picker.editor_ptr;
        list.connect_row_activated(move |_, item| {
            let index = item.index() as usize;
            let Some(entry) = entries.borrow().get(index).cloned() else {
                return;
            };

            let mut codes = selected.borrow_mut();
            let enabled = match codes.iter().position(|code| *code == entry.code) {
                Some(position) => {
                    codes.remove(position);
                    false
                }
                None => {
                    codes.push(entry.code.clone());
                    true
                }
            };
            entry.check.set_visible(enabled);
            summary.set_subtitle(&countries::label_many(&codes));
            drop(codes);
            notify_changed(editor);
        });
    }

    {
        let entries = Rc::clone(&entries);
        search.connect_search_changed(move |entry| {
            let query = entry.text().to_lowercase();
            for item in entries.borrow().iter() {
                item.row.set_visible(
                    query.is_empty()
                        || item.row.title().to_lowercase().contains(&query)
                        || item.code.contains(&query),
                );
            }
        });
    }

    {
        let dialog = dialog.clone();
        done.connect_clicked(move |_| {
            dialog.close();
        });
    }

    dialog.present(Some(&picker.root));
}

#[derive(Clone)]
struct AppRowEntry {
    executable: String,
    row: adw::ActionRow,
    check: gtk::Image,
}

/// Opens the multi-select application dialog. Rows toggle in place and the
/// summary row follows immediately.
fn open_app_picker(
    picker: &Rc<PickerCtx>,
    summary: &adw::ActionRow,
    selected: &Rc<RefCell<Vec<String>>>,
    apps: &Rc<Vec<AppEntry>>,
) {
    let dialog = adw::Dialog::new();
    dialog.set_title("Choose applications");
    dialog.set_content_width(460);
    dialog.set_content_height(560);

    let header = adw::HeaderBar::new();
    let done = gtk::Button::with_label("Done");
    header.pack_end(&done);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);

    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search applications"));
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

    let entries: Rc<RefCell<Vec<AppRowEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let current = selected.borrow().clone();

    for app in apps.iter() {
        let item = adw::ActionRow::builder()
            .title(&app.name)
            .subtitle(&app.executable)
            .activatable(true)
            .build();
        if let Some(icon) = &app.icon {
            let image = gtk::Image::from_gicon(icon);
            image.set_pixel_size(24);
            item.add_prefix(&image);
        }
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.set_visible(
            current
                .iter()
                .any(|executable| executable == &app.executable),
        );
        item.add_suffix(&check);
        list.append(&item);
        entries.borrow_mut().push(AppRowEntry {
            executable: app.executable.clone(),
            row: item,
            check,
        });
    }

    {
        let entries = Rc::clone(&entries);
        let summary = summary.clone();
        let selected = Rc::clone(selected);
        let apps = Rc::clone(apps);
        let editor = picker.editor_ptr;
        list.connect_row_activated(move |_, item| {
            let index = item.index() as usize;
            let Some(entry) = entries.borrow().get(index).cloned() else {
                return;
            };

            let mut executables = selected.borrow_mut();
            let enabled = match executables.iter().position(|app| *app == entry.executable) {
                Some(position) => {
                    executables.remove(position);
                    false
                }
                None => {
                    executables.push(entry.executable.clone());
                    true
                }
            };
            entry.check.set_visible(enabled);
            summary.set_subtitle(&apps_label(&executables, &apps));
            drop(executables);
            notify_changed(editor);
        });
    }

    {
        let entries = Rc::clone(&entries);
        search.connect_search_changed(move |entry| {
            let query = entry.text().to_lowercase();
            for item in entries.borrow().iter() {
                item.row.set_visible(
                    query.is_empty()
                        || item.row.title().to_lowercase().contains(&query)
                        || item.executable.to_lowercase().contains(&query),
                );
            }
        });
    }

    {
        let dialog = dialog.clone();
        done.connect_clicked(move |_| {
            dialog.close();
        });
    }

    dialog.present(Some(&picker.root));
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

#[cfg(test)]
mod tests {
    use super::apps_label;
    use super::parse_apps;
    use super::parse_country_codes;
    use super::AppEntry;

    #[test]
    fn country_codes_are_normalized_and_deduplicated() {
        assert_eq!(
            parse_country_codes(" RU, kz ,ru,,de"),
            vec!["ru".to_string(), "kz".to_string(), "de".to_string()]
        );
        assert!(parse_country_codes("").is_empty());
        assert!(parse_country_codes(" , ").is_empty());
    }

    #[test]
    fn app_names_are_trimmed_and_deduplicated() {
        assert_eq!(
            parse_apps(" firefox, telegram-desktop,firefox, "),
            vec!["firefox".to_string(), "telegram-desktop".to_string()]
        );
        assert!(parse_apps("").is_empty());
    }

    #[test]
    fn app_summary_prefers_display_names() {
        let apps = vec![AppEntry {
            executable: "firefox".to_string(),
            name: "Firefox".to_string(),
            icon: None,
        }];

        assert_eq!(apps_label(&[], &apps), "Not selected");
        assert_eq!(apps_label(&["firefox".to_string()], &apps), "Firefox");
        assert_eq!(apps_label(&["missing".to_string()], &apps), "missing");
        assert_eq!(
            apps_label(
                &[
                    "a".to_string(),
                    "b".to_string(),
                    "c".to_string(),
                    "d".to_string()
                ],
                &apps
            ),
            "4 applications"
        );
    }
}
