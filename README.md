# GNOME WireGuard Manager

Менеджер существующих подключений WireGuard для GNOME. Служба обнаруживает профили NetworkManager и конфигурации `wg-quick`, для которых доступна служба `wg-quick@.service`. Подключения управляются из окна GTK или меню Quick Settings.

Реализован первый рабочий сценарий из [ТЗ](docs/todo.md). GeoIP, раздельное туннелирование, профили маршрутизации, DNS и Kill Switch запланированы в ТЗ.

## Структура

- `src/common/` — общие типы Rust для службы и приложения.
- `src/daemon/` — системная служба Rust, управление подключениями и проверка полномочий через Polkit.
- `src/settings/` — приложение Rust с GTK4 и Libadwaita.
- `src/extension/` — расширение GNOME Shell на GJS.
- `data/` — файлы системной установки.
- `docs/` — техническое задание.

## Сборка

Нужны Rust и Cargo, Meson, Ninja и файлы разработки GTK4 и Libadwaita. Для запуска нужны systemd, системная шина D-Bus и Polkit, а также NetworkManager или WireGuard с `wg-quick`. Метаданные расширения указывают GNOME Shell 51.

```sh
cargo test --locked --workspace
meson setup build --prefix=/usr
meson compile -C build
sudo meson install -C build
sudo systemctl daemon-reload
```

Служба запускается по запросу D-Bus. Включить расширение можно в приложении «Расширения» после повторного входа в сеанс GNOME. Идентификатор расширения — `wireguard-manager@gnomewireguard.github.io`. Окно настроек запускается из меню приложений или командой `vpn-manager-settings`.

Для сборки только службы используйте `meson setup build-daemon --prefix=/usr -Dsettings=false -Dextension=false` или `cargo test --locked -p vpn-manager-daemon`. Расширение можно установить отдельно через Meson с параметрами `-Ddaemon=false -Dsettings=false`.

## Проверка на установленной системе

Запрос списка подключений читает метаданные профилей:

```sh
busctl --system call io.github.gnomewireguard.Manager \
  /io/github/gnomewireguard/Manager io.github.gnomewireguard.Manager GetConnections
```

В окне или Quick Settings выберите существующий профиль. Подключение и отключение запрашивают подтверждение администратора через Polkit. Журнал службы доступен через `journalctl -u vpn-manager.service`.
