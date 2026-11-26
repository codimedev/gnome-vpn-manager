use adw::prelude::*;
use gtk::{gio, glib};
use vpn_common::{Backend, Connection, BUS_NAME, OBJECT_PATH, SETTINGS_APP};

async fn call(
    method: &str,
    parameters: Option<&glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::System).await?;
    let timeout = if method == "GetConnections" {
        25_000
    } else {
        120_000
    };
    bus.call_future(
        Some(BUS_NAME),
        OBJECT_PATH,
        BUS_NAME,
        method,
        parameters,
        None,
        gio::DBusCallFlags::NONE,
        timeout,
    )
    .await
}

async fn refresh(list: &gtk::ListBox, status: &gtk::Label, update: &gtk::Button) {
    let result = async {
        let response = call("GetConnections", None)
            .await
            .map_err(|error| error.to_string())?;
        let (json,) = response
            .get::<(String,)>()
            .ok_or("Некорректный ответ службы")?;
        serde_json::from_str::<Vec<Connection>>(&json).map_err(|error| error.to_string())
    }
    .await;
    let connections = match result {
        Ok(connections) => connections,
        Err(error) => {
            status.set_label(&error);
            return;
        }
    };
    while let Some(row) = list.first_child() {
        list.remove(&row);
    }
    status.set_label(if connections.is_empty() {
        "Подключения WireGuard не найдены"
    } else {
        ""
    });

    for connection in connections {
        let row = adw::ActionRow::new();
        row.set_title(&glib::markup_escape_text(&connection.name));
        let backend = match connection.backend {
            Backend::NetworkManager => "NetworkManager",
            Backend::WgQuick => "wg-quick",
        };
        let state = if connection.active {
            "Подключено"
        } else {
            "Отключено"
        };
        let subtitle = match &connection.interface {
            Some(interface) => format!("{backend} · {interface} · {state}"),
            None => format!("{backend} · {state}"),
        };
        row.set_subtitle(&glib::markup_escape_text(&subtitle));

        let (label, method) = if connection.active {
            ("Отключить", "Disconnect")
        } else {
            ("Подключить", "Connect")
        };
        let button = gtk::Button::with_label(label);
        button.set_valign(gtk::Align::Center);
        let weak_list = list.downgrade();
        let weak_status = status.downgrade();
        let weak_update = update.downgrade();
        button.connect_clicked(move |_| {
            let (Some(list), Some(status), Some(update)) = (
                weak_list.upgrade(),
                weak_status.upgrade(),
                weak_update.upgrade(),
            ) else {
                return;
            };
            let parameters = (connection.id.as_str(),).to_variant();
            list.set_sensitive(false);
            update.set_sensitive(false);
            glib::MainContext::default().spawn_local(async move {
                let result = call(method, Some(&parameters)).await;
                refresh(&list, &status, &update).await;
                if let Err(error) = result {
                    status.set_label(&error.message());
                }
                list.set_sensitive(true);
                update.set_sensitive(true);
            });
        });
        row.add_suffix(&button);
        list.append(&row);
    }
}

fn build_window(app: &adw::Application) {
    if let Some(window) = app.active_window() {
        window.present();
        return;
    }
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("WireGuard")
        .default_width(560)
        .default_height(420)
        .build();
    let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let header = adw::HeaderBar::new();
    let update = gtk::Button::with_label("Обновить");
    header.pack_end(&update);
    root.append(&header);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    let status = gtk::Label::new(Some("Загрузка подключений…"));
    status.set_wrap(true);
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    body.set_margin_top(18);
    body.set_margin_bottom(18);
    body.set_margin_start(18);
    body.set_margin_end(18);
    body.append(&status);
    body.append(&list);
    let scroll = gtk::ScrolledWindow::builder()
        .vexpand(true)
        .child(&body)
        .build();
    root.append(&scroll);
    window.set_content(Some(&root));

    update.connect_clicked(move |button| {
        let list = list.clone();
        let status = status.clone();
        let button = button.clone();
        button.set_sensitive(false);
        list.set_sensitive(false);
        glib::MainContext::default().spawn_local(async move {
            refresh(&list, &status, &button).await;
            list.set_sensitive(true);
            button.set_sensitive(true);
        });
    });
    update.emit_clicked();
    window.present();
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(SETTINGS_APP)
        .build();
    app.connect_activate(build_window);
    app.run()
}
