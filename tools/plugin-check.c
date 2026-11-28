/* SPDX-License-Identifier: GPL-3.0-or-later
 *
 * End-to-end check of NetworkManager's own plugin discovery path.
 *
 * It does exactly what gnome-control-center does:
 *   1. parse the `.name` file,
 *   2. let libnm derive and load `libnm-vpn-plugin-<name>-editor.so`,
 *   3. build the editor and round-trip settings through it.
 *
 * Build:
 *   cc -o plugin-check tools/plugin-check.c $(pkg-config --cflags --libs libnm gtk4)
 */

#include <stdio.h>

#include <NetworkManager.h>
#include <gtk/gtk.h>

static int failures = 0;
static gboolean changed_seen = FALSE;

static void
on_editor_changed(GObject *editor)
{
    (void) editor;
    changed_seen = TRUE;
}

static void
check(int condition, const char *what)
{
    if (condition)
        printf("ok   %s\n", what);
    else {
        printf("FAIL %s\n", what);
        failures++;
    }
}

static GtkWidget *
find_by_name(GtkWidget *widget, const char *name)
{
    GtkWidget *child;

    if (!widget)
        return NULL;
    if (g_strcmp0(gtk_widget_get_name(widget), name) == 0)
        return widget;

    for (child = gtk_widget_get_first_child(widget); child;
         child = gtk_widget_get_next_sibling(child)) {
        GtkWidget *found = find_by_name(child, name);
        if (found)
            return found;
    }
    return NULL;
}

static int
list_plugins(void)
{
    GSList *list = nm_vpn_plugin_info_list_load();
    GSList *iter;

    printf("%-12s %-52s %s\n", "NAME", "SERVICE", "EDITOR MODULE");
    for (iter = list; iter; iter = iter->next) {
        NMVpnPluginInfo *info = iter->data;
        const char *plugin = nm_vpn_plugin_info_get_plugin(info);

        printf("%-12s %-52s %s\n",
               nm_vpn_plugin_info_get_name(info),
               nm_vpn_plugin_info_get_service(info),
               plugin ? plugin : "-");
    }
    g_slist_free_full(list, g_object_unref);
    return 0;
}

int
main(int argc, char **argv)
{
    NMVpnPluginInfo *info;
    NMVpnEditorPlugin *plugin;
    NMConnection *connection;
    NMSettingVpn *vpn;
    NMVpnEditor *editor;
    GError *error = NULL;
    const char *value;
    GtkWidget *url_row;

    if (argc == 1)
        return list_plugins();

    if (argc != 2) {
        fprintf(stderr, "usage: %s /path/to/nm-v2ray-service.name\n", argv[0]);
        return 2;
    }

    info = nm_vpn_plugin_info_new_from_file(argv[1], &error);
    check(info != NULL, "parse .name file");
    if (!info) {
        fprintf(stderr, "error: %s\n", error->message);
        return 1;
    }

    printf("     name=%s service=%s\n",
           nm_vpn_plugin_info_get_name(info),
           nm_vpn_plugin_info_get_service(info));
    check(g_strcmp0(nm_vpn_plugin_info_get_name(info), "v2ray") == 0, "plugin name is v2ray");
    check(g_strcmp0(nm_vpn_plugin_info_get_service(info),
                    "org.freedesktop.NetworkManager.v2ray") == 0,
          "service matches");
    check(nm_vpn_plugin_info_supports_multiple(info), "supports multiple connections");
    check(nm_vpn_plugin_info_supports_safe_private_file_access(info),
          "supports user-owned (private) connections");
    check(nm_vpn_plugin_info_get_program(info) != NULL, "program is set");
    check(nm_vpn_plugin_info_get_auth_dialog(info) != NULL, "auth-dialog is set");

    gtk_init();

    error = NULL;
    plugin = nm_vpn_plugin_info_load_editor_plugin(info, &error);
    check(plugin != NULL, "libnm loads the editor plugin");
    if (!plugin) {
        fprintf(stderr, "error: %s\n", error ? error->message : "unknown");
        return 1;
    }

    connection = (NMConnection *) nm_simple_connection_new();
    vpn = NM_SETTING_VPN(nm_setting_vpn_new());
    g_object_set(vpn, NM_SETTING_VPN_SERVICE_TYPE, "org.freedesktop.NetworkManager.v2ray", NULL);
    nm_connection_add_setting(connection, NM_SETTING(vpn));

    error = NULL;
    editor = nm_vpn_editor_plugin_get_editor(plugin, connection, &error);
    check(editor != NULL, "editor created for a fresh connection");
    if (!editor)
        return 1;

    check(nm_vpn_editor_get_widget(editor) != NULL, "editor widget available");

    url_row = find_by_name(GTK_WIDGET(nm_vpn_editor_get_widget(editor)),
                           "nmv2ray-subscription-url");
    check(url_row != NULL && GTK_IS_EDITABLE(url_row),
          "subscription URL row is present and editable");
    if (url_row) {
        gtk_editable_set_text(GTK_EDITABLE(url_row), "https://example.com/sub");
    }

    /* gcc enables Apply only when the editor emits "changed". */
    changed_seen = FALSE;
    g_signal_connect(editor, "changed", G_CALLBACK(on_editor_changed), NULL);
    if (url_row)
        gtk_editable_set_text(GTK_EDITABLE(url_row), "https://example.com/changed");
    check(changed_seen, "editor emits 'changed' when the URL changes");

    error = NULL;
    check(nm_vpn_editor_update_connection(editor, connection, &error),
          "update_connection writes settings");
    check(error == NULL, "no error from update_connection");

    value = nm_setting_vpn_get_data_item(vpn, "mode");
    check(g_strcmp0(value, "smart") == 0, "mode=smart is stored in vpn.data");

    value = nm_setting_vpn_get_data_item(vpn, "subscription-url");
    check(g_strcmp0(value, "https://example.com/changed") == 0,
          "subscription URL is stored in vpn.data");

    g_print("--- summary: %d failure(s)\n", failures);
    return failures == 0 ? 0 : 1;
}
