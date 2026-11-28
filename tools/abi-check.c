/* SPDX-License-Identifier: GPL-3.0-or-later
 *
 * ABI smoke test for the GTK4 VPN editor plugin.
 *
 * It does what libnm / gnome-control-center do: dlopen() the module, resolve
 * `nm_vpn_editor_plugin_factory`, build an editor for a sample connection and
 * ask for its widget. Requires a running display (GTK4).
 *
 * Build:
 *   cc -o abi-check tools/abi-check.c $(pkg-config --cflags --libs libnm gtk4) -ldl
 */

#include <dlfcn.h>
#include <stdio.h>

#include <NetworkManager.h>
#include <gtk/gtk.h>

typedef NMVpnEditorPlugin *(*FactoryFunc)(GError **error);

static int failures = 0;

static void
check(int condition, const char *what)
{
    if (condition) {
        printf("ok   %s\n", what);
    } else {
        printf("FAIL %s\n", what);
        failures++;
    }
}

int
main(int argc, char **argv)
{
    void *handle;
    FactoryFunc factory;
    NMVpnEditorPlugin *plugin;
    NMConnection *connection;
    NMVpnEditor *editor;
    GObject *widget;
    GError *error = NULL;
    char *name = NULL;
    char *service = NULL;
    char *description = NULL;

    if (argc != 2) {
        fprintf(stderr, "usage: %s /path/to/libnm-vpn-plugin-v2ray-editor.so\n", argv[0]);
        return 2;
    }

    handle = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
    if (!handle) {
        fprintf(stderr, "FAIL dlopen: %s\n", dlerror());
        return 1;
    }
    printf("ok   dlopen\n");

    factory = (FactoryFunc) dlsym(handle, "nm_vpn_editor_plugin_factory");
    if (!factory) {
        fprintf(stderr, "FAIL dlsym: %s\n", dlerror());
        return 1;
    }
    printf("ok   dlsym nm_vpn_editor_plugin_factory\n");

    gtk_init();

    plugin = factory(&error);
    check(plugin != NULL, "factory returns NMVpnEditorPlugin");
    if (!plugin) {
        fprintf(stderr, "error: %s\n", error ? error->message : "unknown");
        return 1;
    }

    check(NM_IS_VPN_EDITOR_PLUGIN(plugin), "object implements NMVpnEditorPlugin");

    g_object_get(plugin,
                 NM_VPN_EDITOR_PLUGIN_NAME, &name,
                 NM_VPN_EDITOR_PLUGIN_SERVICE, &service,
                 NM_VPN_EDITOR_PLUGIN_DESCRIPTION, &description,
                 NULL);
    printf("     name=%s service=%s\n", name ? name : "(null)", service ? service : "(null)");
    check(name && *name, "name property");
    check(service && g_strcmp0(service, "org.freedesktop.NetworkManager.v2ray") == 0,
          "service property");

    connection = (NMConnection *) nm_simple_connection_new();
    {
        NMSettingVpn *vpn = NM_SETTING_VPN(nm_setting_vpn_new());
        nm_setting_vpn_add_data_item(vpn, "mode", "smart");
        g_object_set(vpn, NM_SETTING_VPN_SERVICE_TYPE, "org.freedesktop.NetworkManager.v2ray", NULL);
        nm_connection_add_setting(connection, NM_SETTING(vpn));
    }

    g_clear_error(&error);
    editor = nm_vpn_editor_plugin_get_editor(plugin, connection, &error);
    check(editor != NULL && NM_IS_VPN_EDITOR(editor), "get_editor returns NMVpnEditor");
    if (!editor) {
        fprintf(stderr, "error: %s\n", error ? error->message : "unknown");
        return 1;
    }

    widget = nm_vpn_editor_get_widget(editor);
    check(widget != NULL && GTK_IS_WIDGET(widget), "editor widget is a GtkWidget");

    nm_vpn_editor_update_connection(editor, connection, &error);
    check(error == NULL, "update_connection succeeds");

    g_print("--- summary: %d failure(s)\n", failures);
    return failures == 0 ? 0 : 1;
}
