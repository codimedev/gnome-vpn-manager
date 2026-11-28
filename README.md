# NetworkManager V2Ray plugin

VPN-плагин NetworkManager для V2Ray/Xray с подписками и режимом Smart Connect.
Интеграция штатная: Quick Settings, `Settings → Network → VPN`, `Add VPN`,
редактор профиля на GTK4. Своих расширений GNOME Shell нет.

**Статус: этап 4.** Редактор, плагин NetworkManager, helper подписок и запуск
движка Xray с TUN готовы: активация скачивает подписку, замеряет серверы,
выбирает по правилу Smart Connect, генерирует конфиг Xray, поднимает TUN и
отдаёт IPv4-конфиг в NetworkManager. Требуется установленный `xray` (AUR).

## Что уже работает

| Компонент | Состояние |
|---|---|
| `nm-v2ray-service.name` + обнаружение плагина через libnm | ✅ |
| D-Bus-плагин: Connect/NeedSecrets/Disconnect, StateChanged, Failure | ✅ проверено на приватной шине |
| GTK4-редактор (`cdylib` на Rust + C-шим ABI) | ✅ открывается, пишет настройки |
| Алгоритм Smart Connect (`P_pref <= K * P_min`) | ✅ 17 тестов |
| Парсер подписок (первый срез: протоколы, base64) | ✅ |
| TCP-замер задержки (медиана, пул потоков) | ✅ |
| `install.sh` / `uninstall.sh`, `PKGBUILD` | ✅ |
| Helper: HTTP-подписка, парсинг, кеш, замеры, D-Bus | ✅ проверено с локальным HTTP-сервером |
| Выбор сервера Smart Connect по живым замерам | ✅ в логах `smart connect selected a server` |
| Генератор конфига Xray (vless/vmess/trojan/ss) | ✅ 33 теста в `core` |
| Запуск Xray: transient unit, CAP_NET_ADMIN, TUN | ✅ код готов, нужен `xray` |
| Ip4Config в NetworkManager, DNS через профиль | ✅ `Config`/`Ip4Config` сигналы |


Проверено на Arch Linux: NetworkManager 1.58.1, GTK 4.24.2, libadwaita 1.10.0,
gnome-control-center 51.2.1, rustc 1.100.

## Структура

```
crates/
├── core/     # модель, алгоритм выбора, парсинг подписок (без I/O)
├── nm/       # константы и ключи профиля NetworkManager
├── probe/    # TCP-замеры задержки
├── service/  # nm-v2ray-service — D-Bus-плагин NetworkManager, engine.rs — запуск Xray
├── helper/   # nm-v2ray-helper — подписки, кеш, замеры (systemd, uid nm-v2ray)
├── editor/   # GTK4-редактор: shim/shim.c (ABI) + src/lib.rs (UI)
├── auth-dialog/ # nm-v2ray-auth-dialog — быстрый ответ секрет-агенту
└── ctl/      # nm-v2rayctl — отладочная CLI
data/         # .name-файл плагина
tools/        # abi-check / plugin-check — проверки без root
```

Устанавливаемые пути:

```
/usr/lib/NetworkManager/VPN/nm-v2ray-service.name
/usr/lib/NetworkManager/libnm-vpn-plugin-v2ray-editor.so
/usr/libexec/nm-v2ray-service
/usr/libexec/nm-v2ray-helper
/usr/libexec/nm-v2ray-auth-dialog
/usr/lib/systemd/system/nm-v2ray-helper.service
/usr/lib/sysusers.d/nm-v2ray.conf
/usr/share/dbus-1/system.d/org.freedesktop.NetworkManager.v2ray.conf
/var/lib/nm-v2ray/            # кеш подписок, 0700, uid nm-v2ray
```

`libnm` ищет модуль редактора относительно `/usr/lib/NetworkManager`, поэтому
`.so` лежит рядом с каталогом `VPN/`, а не внутри него.

## Команды

```bash
cargo test                       # логика: выбор сервера, парсер, замеры
cargo clippy --all-targets
./tools/abi-check.sh             # dlopen + фабрика + виджет
./tools/plugin-check.sh          # полный путь libnm (как в gnome-control-center)
PROFILE=release ./tools/plugin-check.sh
./tools/service-smoke.sh         # плагин + helper на приватной шине, без root
./tools/helper-smoke.sh          # helper отдельно: Refresh/GetServers/Probe/GetStatus
./tools/auth-dialog-smoke.sh     # протокол auth-dialog (stdin -> exit 0 без вывода)
./tools/xray-config-check.sh     # все сгенерированные конфиги прогоняются через `xray -test`

./install.sh                     # сборка + установка + рестарт NetworkManager
./install.sh --no-restart        # если менялся только сервис/helper
./install.sh --uninstall --purge # удалить плагин и его профили
```

После установки: `Settings → Network → VPN → + → V2Ray / Xray`.

## Отладочная CLI

```bash
cargo run -p nm-v2ray-ctl -- select --preferred tokyo tokyo=40 fast=25
cargo run -p nm-v2ray-ctl -- select fast=25 slow=80
cargo run -p nm-v2ray-ctl -- probe 1.1.1.1:443 example.com:443
```

## Устройство редактора

`gnome-control-center` делает `dlopen()` модуля и ищет символ
`nm_vpn_editor_plugin_factory`. Символ экспортируется из Rust (иначе линкер
скрывает его при линковке C-статики в `cdylib`), а GObject-интерфейсы
`NMVpnEditorPlugin`/`NMVpnEditor` реализованы в `shim/shim.c` (~300 строк).
Виджеты и логика — в Rust (`gtk4` + `libadwaita`).

Пришлось включить feature `gtk4/unsafe-assume-initialized`: gtk4-rs считает
GTK неинициализированным, если `gtk_init()` вызвал не Rust, а
`gnome-control-center`. Для плагина, загружаемого в уже работающее приложение,
это и есть ожидаемый режим.

## Как устроен D-Bus-плагин

`nm-v2ray-service` после запуска занимает на системной шине имя
`org.freedesktop.NetworkManager.v2ray` и экспортирует объект
`/org/freedesktop/NetworkManager/VPN/Plugin`.

- `--bus-name <name>` — NetworkManager запускает плагин с уникальным именем на
  каждую активацию (`...v2ray.Connection_3`), и плагин обязан занять именно его.
  Без аргумента используется базовое имя.
- `Connect` / `ConnectInteractive` — разбор профиля (`vpn.data`, `vpn.secrets`),
  запуск задачи активации. Методы ничего не возвращают: прогресс идёт только
  через `StateChanged`/`Failure` (NetworkManager строго проверяет сигнатуру
  ответа).
- `NeedSecrets` — всегда возвращает пустую строку. Интерактивный запрос
  секретов потребовал бы `auth-dialog`-бинарник, с которым gnome-shell общается
  по приватному протоколу; это возможное расширение, не MVP. Если URL нет,
  подключение сразу падает с `LOGIN_FAILED` и понятной записью в журнале.

### auth-dialog

`nm-v2ray-auth-dialog` объявлен в `.name` в группе `[GNOME]`
(`auth-dialog=...`) и не показывает UI: он читает keyfile соединения из stdin
до `DONE` и завершается с кодом 0, то есть «секретов нет, подтверждено».
Это разрывает 25-секундное ожидание секрет-агента при открытии профиля.

Важно: ключ должен лежать именно в `[GNOME]`, иначе libnm его не видит
(`nm_vpn_plugin_info_get_auth_dialog` читает эту группу).

### Где хранится URL подписки

Сейчас URL лежит в `vpn.data["subscription-url"]` (fallback — `vpn.secrets`).
Причина: gcc при открытии VPN-страницы запрашивает секреты через
`GetSecrets`, NetworkManager идёт к секрет-агенту gnome-shell, а тот ищет
`auth-dialog` для типа плагина. Без него запрос висит 25 секунд, диалог
показывает бесконечную загрузку, а последующий Apply может стереть секрет.

Плата: URL виден в `nmcli connection show` владельцу профиля. Путь к
«правильному» хранению — свой `auth-dialog` с UI и протоколом
`SET key value`, после которого URL можно вернуть в `vpn.secrets`.
- `Disconnect` — отменяет задачу активации, `STOPPING` → `STOPPED`.
- Сигналы: `StateChanged` + `PropertiesChanged(State)`, `Failure`.
- После `Disconnect` процесс завершается: NetworkManager запускает отдельный
  процесс на каждую активацию, иначе остаются сироты.

Имя на системной шине требует политики: в базовом `system.conf` стоит
`<deny own="*"/>`, поэтому в пакет входит
`/usr/share/dbus-1/system.d/org.freedesktop.NetworkManager.v2ray.conf`
с `own` + `own_prefix` (имена с суффиксом на каждую активацию).

`dbus-broker` не понимает `send_destination_prefix` и отвергает файл целиком,
поэтому в политике только точный `send_destination`; root и так может слать
вызовы своему плагину.

## Helper подписок

`nm-v2ray-helper` — отдельный systemd-сервис под пользователем `nm-v2ray`,
без root и с харденингом (`ProtectSystem=strict`, `NoNewPrivileges`,
`RestrictAddressFamilies`, `SystemCallFilter`). Держит кеш в
`/var/lib/nm-v2ray` (0700) и отдаёт по system D-Bus:

```
GetServers(sub_id)          -> JSON | "null"
Refresh(sub_id, url)        -> {"ok", "count", "fetched_at", "error"}
Probe(sub_id)               -> [{"id", "latency_ms"}]
GetStatus()                 -> {"state_dir", "subscriptions"}
```

URL подписки **никогда** не сохраняется и не логируется: в кеше только
разобранные серверы и время загрузки.

Замеры задержки кешируются отдельно (`probe-<id>.json`), потому что при поднятом
туннеле маршрут по умолчанию идёт в `nmv2ray0` и любой TCP-коннект принимает
локальный TUN Xray — все серверы показывали бы ~1 мс.

Решение: helper получает `CAP_NET_RAW` и при активном туннеле привязывает
измерительные сокеты к физическому интерфейсу (`SO_BINDTODEVICE`), который
находится по `/proc/net/route` как default-маршрут не через `nmv2ray*`/`tun*`.
Тогда пинг остаётся реальным при подключённом VPN. Если привязка недоступна,
отдаются последние сохранённые замеры, а не ложные 1 мс.

Плагин при активации: `GetServers` → при пустом кеше `Refresh` → `Probe` →
`select()` из `core` → запись выбранного сервера в журнал.

## Движок Xray

Выбранный сервер превращается в конфиг Xray (`core::xray`):

- outbound по протоколу: vless/vmess (vnext + users), trojan, shadowsocks;
- transport: tcp/ws/grpc/http, security: tls/reality, sni, path, host, fp, pbk, sid, flow;
- inbound: `tun` с `gateway`, `autoSystemRoutingTable: ["0.0.0.0/0"]`,
  `autoOutboundsInterface: auto` и DNS-серверами.

Запуск (`service::engine`):

1. конфиг пишется в `/run/nm-v2ray-<uuid>/config.json` (0600, root);
2. `xray run -test -config ...` — отказ до запуска, если конфиг невалиден;
3. `systemd-run --unit=nm-v2ray-<uuid>` с
   `CapabilityBoundingSet=CAP_NET_ADMIN CAP_NET_RAW CAP_NET_BIND_SERVICE`,
   `NoNewPrivileges`, `ProtectSystem=full`, `ProtectHome`, `PrivateTmp`.
   Движок остаётся root не по желанию: NetworkManager запускает VPN-плагин от
   root, но без `CAP_CHOWN`, поэтому конфиг нельзя передать другому
   пользователю. Ограничение — минимальный набор capabilities;
4. ожидание появления `/sys/class/net/nmv2ray0` (до 10 с);
5. сигналы `Config` (`tundev`, `mtu`, `has-ip4`) и `Ip4Config`
   (`address`, `prefix`, `gateway`, `dns`, `never-default`) и только потом
   `StateChanged(STARTED)`;
6. `Disconnect` останавливает unit и удаляет каталог.

Отладка конфига без root:

```bash
cargo run -p nm-v2ray-ctl -- config "vless://...#Node"
cargo run -p nm-v2ray-ctl -- config --test "vless://...#Node"   # + xray -test
```

Известные ограничения, которые надо проверить на живой сети:

- IPv6 не перехватывается (`::/0` в маршрутах не добавлен) — возможна утечка IPv6;
- kill-switch отсутствует: при падении Xray трафик уйдёт напрямую;
- фактическая схема `tun`-inbound сверяется с версией Xray через `xray-config-check.sh`.

## Дальше

Этап 5 — проверка на живой сети: утечки DNS/IPv6, поведение при падении движка,
повторные попытки с другими серверами, `nm-connection-editor` и упаковка в AUR.

## Особенности NetworkManager, на которые уже наступили

- **`supports-safe-private-file-access=true` обязателен.** GNOME Settings создаёт
  профили, принадлежащие пользователю (`connection.permissions`), и NM отказывается
  их активировать, если плагин не объявил этот флаг:
  `The 'v2ray' plugin doesn't support private connections.`
  Флаг разрешает root-процессу плагина работать с таким профилем, поэтому
  действует инвариант: **сервис не должен открывать пути к файлам из профиля**.
  Плагин читает только URL подписки и пишет свой конфиг в `/run/nm-v2ray`.
- **`[libnm] plugin=` и расположение `.so`.** Модуль редактора ищется
  относительно `/usr/lib/NetworkManager`, а не в `VPN/`.
- **Перезапуск NM нужен только при смене `.name`.** Изменения бинарника сервиса
  подхватываются на следующем подключении.
- **Выбор сервера — список, а не поле ввода.** Строка «Preferred server» открывает
  диалог с поиском; данные берутся у helper'а (`GetServers`), имя выбранного
  сервера подтягивается сразу при открытии профиля (только из кеша, без сети), а
  при открытии списка запускается `Probe` и слева от протокола появляется
  задержка в мс.
- **Apply включается только по сигналу `changed`.** `gnome-control-center`
  активирует кнопку Apply, когда `NMVpnEditor` эмитит сигнал `changed`. Шим
  подключается к полю URL (`changed`), переключателю Smart Connect
  (`notify::active`) и вызывает `nmv2ray_shim_emit_changed()` из Rust после
  выбора сервера в диалоге. Открытие диалога само по себе профиль не помечает.
- **Редактор перезагружается только вместе с gnome-control-center.** gcc держит
  модуль `.so` в памяти (`g_module_open`) и не перечитывает его при закрытии
  диалога. После `install.sh` нужно полностью закрыть Settings (все окна) и
  открыть заново, иначе работает старая версия редактора.

