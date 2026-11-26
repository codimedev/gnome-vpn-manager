import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as QuickSettings from 'resource:///org/gnome/shell/ui/quickSettings.js';
import {PopupMenuItem} from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BUS_NAME = 'io.github.gnomewireguard.Manager';
const OBJECT_PATH = '/io/github/gnomewireguard/Manager';
const SETTINGS_APP = 'io.github.gnomewireguard.Settings.desktop';

const WireGuardToggle = GObject.registerClass(
class WireGuardToggle extends QuickSettings.QuickMenuToggle {
    _init() {
        super._init({
            title: 'WireGuard',
            iconName: 'network-vpn-symbolic',
            toggleMode: false,
        });

        this._cancel = new Gio.Cancellable();
        this._connections = [];
        this._busy = false;
        this._refreshAgain = false;
        this.menu.setHeader('network-vpn-symbolic', 'WireGuard');
        this.connect('clicked', () => {
            const connection = this._connections.find(item => item.active) ?? this._connections[0];
            if (connection)
                this._change(connection);
        });
        this.menu.connect('open-state-changed', (_menu, open) => {
            if (open)
                this.refresh();
        });

        const bus = Gio.DBus.system;
        this._subscriptions = [
            bus.signal_subscribe(BUS_NAME, BUS_NAME, 'ConnectionChanged', OBJECT_PATH, null,
                Gio.DBusSignalFlags.NONE, () => this.refresh()),
            bus.signal_subscribe('org.freedesktop.NetworkManager', 'org.freedesktop.DBus.Properties',
                'PropertiesChanged', '/org/freedesktop/NetworkManager',
                'org.freedesktop.NetworkManager', Gio.DBusSignalFlags.NONE, () => this.refresh()),
            bus.signal_subscribe('org.freedesktop.systemd1', 'org.freedesktop.DBus.Properties',
                'PropertiesChanged', null, 'org.freedesktop.systemd1.Unit',
                Gio.DBusSignalFlags.NONE, (_bus, _sender, path) => {
                    if (path.startsWith('/org/freedesktop/systemd1/unit/wg_2dquick'))
                        this.refresh();
                }),
        ];
        this.connect('destroy', () => {
            this._cancel.cancel();
            for (const subscription of this._subscriptions)
                bus.signal_unsubscribe(subscription);
        });

        this._render('Loading…');
        this.refresh();
    }

    _call(method, parameters, callback) {
        const timeout = method === 'GetConnections' ? 25000 : 120000;
        Gio.DBus.system.call(BUS_NAME, OBJECT_PATH, BUS_NAME, method, parameters, null,
            Gio.DBusCallFlags.NONE, timeout, this._cancel, (bus, result) => {
                if (this._cancel.is_cancelled())
                    return;
                let reply;
                try {
                    reply = bus.call_finish(result);
                } catch (error) {
                    callback(null, error);
                    return;
                }
                callback(reply, null);
            });
    }

    refresh(operationError = null) {
        if (this._busy) {
            this._refreshAgain = true;
            return;
        }
        this._busy = true;
        this._call('GetConnections', null, (reply, error) => {
            this._busy = false;
            if (!error) {
                try {
                    this._connections = JSON.parse(reply.deepUnpack()[0]);
                } catch (parseError) {
                    error = parseError;
                }
            }
            if (error)
                this._connections = [];
            this._render(operationError?.message ?? error?.message);
            if (this._refreshAgain) {
                this._refreshAgain = false;
                this.refresh(operationError);
            }
        });
    }

    _change(connection) {
        if (this._busy)
            return;
        this._busy = true;
        const method = connection.active ? 'Disconnect' : 'Connect';
        this._call(method, new GLib.Variant('(s)', [connection.id]), (_reply, error) => {
            this._busy = false;
            this._refreshAgain = false;
            this.refresh(error);
        });
    }

    _render(message = null) {
        this.menu.removeAll();
        const active = this._connections.filter(connection => connection.active);
        this.checked = active.length > 0;
        this.subtitle = active.map(connection => connection.name).join(', ') || 'Disconnected';

        if (message || this._connections.length === 0)
            this.menu.addMenuItem(new PopupMenuItem(message ?? 'No WireGuard connections', {reactive: false}));
        for (const connection of this._connections) {
            const label = connection.active ? `Disconnect ${connection.name}` : `Connect ${connection.name}`;
            const item = new PopupMenuItem(label);
            item.connect('activate', () => this._change(connection));
            this.menu.addMenuItem(item);
        }

        const settings = Gio.DesktopAppInfo.new(SETTINGS_APP);
        if (settings) {
            const item = new PopupMenuItem('WireGuard settings');
            item.connect('activate', () => settings.launch([], null));
            this.menu.addMenuItem(item);
        }
    }
});

export default class WireGuardExtension extends Extension {
    enable() {
        this._indicator = new QuickSettings.SystemIndicator();
        this._indicator.quickSettingsItems.push(new WireGuardToggle());
        Main.panel.statusArea.quickSettings.addExternalIndicator(this._indicator);
    }

    disable() {
        for (const item of this._indicator.quickSettingsItems)
            item.destroy();
        this._indicator.destroy();
        this._indicator = null;
    }
}
