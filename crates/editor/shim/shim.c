/* SPDX-License-Identifier: MIT
 *
 * C ABI shim for the GNOME Settings (gnome-control-center) VPN editor plugin.
 *
 * libnm loads this module with g_module_open() and resolves
 * `nm_vpn_editor_plugin_factory`, which must return a GObject implementing
 * NMVpnEditorPlugin. Implementing that GObject interface from Rust is possible
 * but fragile, so the ABI lives here and every widget and every decision is
 * made in Rust.
 *
 * Rust exports (called from here):
 *   nmv2ray_rust_editor_new()
 *   nmv2ray_rust_editor_widget()
 *   nmv2ray_rust_editor_update()
 *   nmv2ray_rust_editor_free()
 *
 * This file exports (called from Rust):
 *   nmv2ray_shim_factory()
 *   nmv2ray_shim_set_vpn_data()
 *   nmv2ray_shim_set_vpn_secret()
 *   nmv2ray_shim_get_vpn_data()
 */

#include <NetworkManager.h>
#include <gtk/gtk.h>

/* ------------------------------------------------------------------ */
/* Rust side of the boundary                                           */
/* ------------------------------------------------------------------ */

extern gpointer nmv2ray_rust_editor_new(NMConnection *connection, gpointer editor);
extern GtkWidget *nmv2ray_rust_editor_widget(gpointer handle);
extern gboolean nmv2ray_rust_editor_update(gpointer handle,
                                           NMConnection *connection,
                                           GError **error);
extern void nmv2ray_rust_editor_free(gpointer handle);

/* ------------------------------------------------------------------ */
/* Editor object (implements NMVpnEditor)                              */
/* ------------------------------------------------------------------ */

typedef struct _NmV2rayEditor NmV2rayEditor;
typedef struct _NmV2rayEditorClass NmV2rayEditorClass;

GType nm_v2ray_editor_get_type(void) G_GNUC_CONST;

#define NM_V2RAY_TYPE_EDITOR (nm_v2ray_editor_get_type())
#define NM_V2RAY_EDITOR(obj) \
    (G_TYPE_CHECK_INSTANCE_CAST((obj), NM_V2RAY_TYPE_EDITOR, NmV2rayEditor))

struct _NmV2rayEditor {
    GObject parent_instance;

    NMConnection *connection;
    gpointer rust;
    GtkWidget *widget;
};

struct _NmV2rayEditorClass {
    GObjectClass parent_class;
};

static void nm_v2ray_editor_iface_init(NMVpnEditorInterface *iface);

G_DEFINE_TYPE_WITH_CODE(NmV2rayEditor,
                        nm_v2ray_editor,
                        G_TYPE_OBJECT,
                        G_IMPLEMENT_INTERFACE(NM_TYPE_VPN_EDITOR, nm_v2ray_editor_iface_init))

static void
nm_v2ray_editor_init(NmV2rayEditor *self)
{
    (void) self;
}

static GObject *
nm_v2ray_editor_get_widget(NMVpnEditor *editor)
{
    NmV2rayEditor *self = NM_V2RAY_EDITOR(editor);
    return self->widget ? G_OBJECT(self->widget) : NULL;
}

static gboolean
nm_v2ray_editor_update_connection(NMVpnEditor *editor, NMConnection *connection, GError **error)
{
    NmV2rayEditor *self = NM_V2RAY_EDITOR(editor);
    if (!self->rust)
        return FALSE;
    return nmv2ray_rust_editor_update(self->rust, connection, error);
}

static void
nm_v2ray_editor_changed(NMVpnEditor *editor)
{
    (void) editor;
}

static void
nm_v2ray_editor_iface_init(NMVpnEditorInterface *iface)
{
    iface->get_widget = nm_v2ray_editor_get_widget;
    iface->update_connection = nm_v2ray_editor_update_connection;
    iface->changed = nm_v2ray_editor_changed;
}

static void
nm_v2ray_editor_finalize(GObject *object)
{
    NmV2rayEditor *self = NM_V2RAY_EDITOR(object);

    if (self->rust) {
        nmv2ray_rust_editor_free(self->rust);
        self->rust = NULL;
    }
    g_clear_object(&self->connection);
    self->widget = NULL;

    G_OBJECT_CLASS(nm_v2ray_editor_parent_class)->finalize(object);
}

static void
nm_v2ray_editor_class_init(NmV2rayEditorClass *klass)
{
    GObjectClass *object_class = G_OBJECT_CLASS(klass);
    object_class->finalize = nm_v2ray_editor_finalize;
}

/* gcc enables its Apply button only when the editor emits "changed". */
static GtkWidget *
nmv2ray_find_widget(GtkWidget *widget, const char *name)
{
    GtkWidget *child;

    if (!widget)
        return NULL;
    if (g_strcmp0(gtk_widget_get_name(widget), name) == 0)
        return widget;

    for (child = gtk_widget_get_first_child(widget); child;
         child = gtk_widget_get_next_sibling(child)) {
        GtkWidget *found = nmv2ray_find_widget(child, name);
        if (found)
            return found;
    }
    return NULL;
}

static void
nm_v2ray_editor_widget_changed(GtkWidget *widget, gpointer user_data)
{
    (void) widget;
    g_signal_emit_by_name(NM_VPN_EDITOR(user_data), "changed");
}

static void
nm_v2ray_editor_property_changed(GObject *object, GParamSpec *pspec, gpointer user_data)
{
    (void) object;
    (void) pspec;
    g_signal_emit_by_name(NM_VPN_EDITOR(user_data), "changed");
}

static void
nm_v2ray_editor_connect_changes(NmV2rayEditor *self)
{
    GtkWidget *widget;

    widget = nmv2ray_find_widget(self->widget, "nmv2ray-subscription-url");
    if (widget && GTK_IS_EDITABLE(widget)) {
        g_signal_connect(widget, "changed",
                         G_CALLBACK(nm_v2ray_editor_widget_changed), self);
    }

    widget = nmv2ray_find_widget(self->widget, "nmv2ray-smart-connect");
    if (widget) {
        g_signal_connect(widget, "notify::active",
                         G_CALLBACK(nm_v2ray_editor_property_changed), self);
    }

    widget = nmv2ray_find_widget(self->widget, "nmv2ray-geoip-bypass");
    if (widget) {
        g_signal_connect(widget, "notify::active",
                         G_CALLBACK(nm_v2ray_editor_property_changed), self);
    }

    /* The preferred server is chosen inside a dialog, so Rust calls
     * nmv2ray_shim_emit_changed() when the selection actually changes. Opening
     * the dialog must not mark the profile as modified. */
}

static NMVpnEditor *
nm_v2ray_editor_new(NMConnection *connection)
{
    NmV2rayEditor *self;

    self = g_object_new(NM_V2RAY_TYPE_EDITOR, NULL);
    self->connection = g_object_ref(connection);
    self->rust = nmv2ray_rust_editor_new(connection, self);
    if (self->rust)
        self->widget = nmv2ray_rust_editor_widget(self->rust);

    if (self->widget)
        nm_v2ray_editor_connect_changes(self);

    return NM_VPN_EDITOR(self);
}

/* ------------------------------------------------------------------ */
/* Plugin object (implements NMVpnEditorPlugin)                        */
/* ------------------------------------------------------------------ */

typedef struct _NmV2rayEditorPlugin NmV2rayEditorPlugin;
typedef struct _NmV2rayEditorPluginClass NmV2rayEditorPluginClass;

GType nm_v2ray_editor_plugin_get_type(void) G_GNUC_CONST;

#define NM_V2RAY_TYPE_EDITOR_PLUGIN (nm_v2ray_editor_plugin_get_type())
#define NM_V2RAY_EDITOR_PLUGIN(obj) \
    (G_TYPE_CHECK_INSTANCE_CAST((obj), NM_V2RAY_TYPE_EDITOR_PLUGIN, NmV2rayEditorPlugin))

struct _NmV2rayEditorPlugin {
    GObject parent_instance;
};

struct _NmV2rayEditorPluginClass {
    GObjectClass parent_class;
};

enum {
    PROP_0,
    PROP_NAME,
    PROP_SERVICE,
    PROP_DESCRIPTION,
    N_PROPERTIES,
};

static void nm_v2ray_editor_plugin_iface_init(NMVpnEditorPluginInterface *iface);

G_DEFINE_TYPE_WITH_CODE(
    NmV2rayEditorPlugin,
    nm_v2ray_editor_plugin,
    G_TYPE_OBJECT,
    G_IMPLEMENT_INTERFACE(NM_TYPE_VPN_EDITOR_PLUGIN, nm_v2ray_editor_plugin_iface_init))

static void
nm_v2ray_editor_plugin_init(NmV2rayEditorPlugin *self)
{
    (void) self;
}

static void
nm_v2ray_editor_plugin_get_property(GObject *object,
                                    guint prop_id,
                                    GValue *value,
                                    GParamSpec *pspec)
{
    (void) object;

    switch (prop_id) {
    case PROP_NAME:
        g_value_set_string(value, "V2Ray / Xray");
        break;
    case PROP_SERVICE:
        g_value_set_string(value, "org.freedesktop.NetworkManager.v2ray");
        break;
    case PROP_DESCRIPTION:
        g_value_set_string(value, "V2Ray/Xray client with subscriptions and Smart Connect");
        break;
    default:
        G_OBJECT_WARN_INVALID_PROPERTY_ID(object, prop_id, pspec);
        break;
    }
}

static NMVpnEditor *
plugin_get_editor(NMVpnEditorPlugin *plugin, NMConnection *connection, GError **error)
{
    (void) plugin;
    (void) error;

    return nm_v2ray_editor_new(connection);
}

static NMVpnEditorPluginCapability
plugin_get_capabilities(NMVpnEditorPlugin *plugin)
{
    (void) plugin;
    return NM_VPN_EDITOR_PLUGIN_CAPABILITY_IPV6;
}

static NMConnection *
plugin_import_from_file(NMVpnEditorPlugin *plugin, const char *path, GError **error)
{
    (void) plugin;
    (void) path;
    (void) error;
    return NULL;
}

static gboolean
plugin_export_to_file(NMVpnEditorPlugin *plugin,
                      const char *path,
                      NMConnection *connection,
                      GError **error)
{
    (void) plugin;
    (void) path;
    (void) connection;
    (void) error;
    return FALSE;
}

static char *
plugin_get_suggested_filename(NMVpnEditorPlugin *plugin, NMConnection *connection)
{
    (void) plugin;
    (void) connection;
    return NULL;
}

static void
plugin_notify_plugin_info_set(NMVpnEditorPlugin *plugin, NMVpnPluginInfo *plugin_info)
{
    (void) plugin;
    (void) plugin_info;
}

static const NMVpnEditorPluginVT *
plugin_get_vt(NMVpnEditorPlugin *plugin, gsize *out_vt_size)
{
    (void) plugin;
    if (out_vt_size)
        *out_vt_size = 0;
    return NULL;
}

static void
nm_v2ray_editor_plugin_iface_init(NMVpnEditorPluginInterface *iface)
{
    iface->get_editor = plugin_get_editor;
    iface->get_capabilities = plugin_get_capabilities;
    iface->import_from_file = plugin_import_from_file;
    iface->export_to_file = plugin_export_to_file;
    iface->get_suggested_filename = plugin_get_suggested_filename;
    iface->notify_plugin_info_set = plugin_notify_plugin_info_set;
    iface->get_vt = plugin_get_vt;
}

static void
nm_v2ray_editor_plugin_class_init(NmV2rayEditorPluginClass *klass)
{
    GObjectClass *object_class = G_OBJECT_CLASS(klass);
    GParamSpec *properties[N_PROPERTIES] = {NULL};

    object_class->get_property = nm_v2ray_editor_plugin_get_property;

    properties[PROP_NAME] = g_param_spec_string(
        NM_VPN_EDITOR_PLUGIN_NAME, NULL, NULL, NULL, G_PARAM_READABLE | G_PARAM_STATIC_STRINGS);
    properties[PROP_SERVICE] = g_param_spec_string(
        NM_VPN_EDITOR_PLUGIN_SERVICE, NULL, NULL, NULL, G_PARAM_READABLE | G_PARAM_STATIC_STRINGS);
    properties[PROP_DESCRIPTION] = g_param_spec_string(NM_VPN_EDITOR_PLUGIN_DESCRIPTION,
                                                       NULL,
                                                       NULL,
                                                       NULL,
                                                       G_PARAM_READABLE | G_PARAM_STATIC_STRINGS);

    g_object_class_install_properties(object_class, N_PROPERTIES, properties);
}

NMVpnEditorPlugin *
nmv2ray_shim_factory(GError **error)
{
    (void) error;
    return g_object_new(NM_V2RAY_TYPE_EDITOR_PLUGIN, NULL);
}

/* ------------------------------------------------------------------ */
/* NMConnection helpers for Rust                                       */
/* ------------------------------------------------------------------ */

static NMSettingVpn *
ensure_vpn_setting(NMConnection *connection)
{
    NMSetting *setting;

    setting = nm_connection_get_setting(connection, NM_TYPE_SETTING_VPN);
    if (setting)
        return NM_SETTING_VPN(setting);

    setting = nm_setting_vpn_new();
    nm_connection_add_setting(connection, setting);
    return NM_SETTING_VPN(setting);
}

/* Called from Rust whenever the user changes something that lives in a widget
 * we do not connect to from C (for example the server picked in the dialog). */
void
nmv2ray_shim_emit_changed(gpointer editor)
{
    if (editor)
        g_signal_emit_by_name(NM_VPN_EDITOR(editor), "changed");
}

gboolean
nmv2ray_shim_set_vpn_data(NMConnection *connection, const char *key, const char *value)
{
    if (!connection || !key || !value)
        return FALSE;

    nm_setting_vpn_add_data_item(ensure_vpn_setting(connection), key, value);
    return TRUE;
}

gboolean
nmv2ray_shim_set_vpn_secret(NMConnection *connection, const char *key, const char *value)
{
    if (!connection || !key || !value)
        return FALSE;

    nm_setting_vpn_add_secret(ensure_vpn_setting(connection), key, value);
    return TRUE;
}

char *
nmv2ray_shim_get_vpn_data(NMConnection *connection, const char *key)
{
    NMSetting *setting;

    if (!connection || !key)
        return NULL;

    setting = nm_connection_get_setting(connection, NM_TYPE_SETTING_VPN);
    if (!setting)
        return NULL;

    return g_strdup(nm_setting_vpn_get_data_item(NM_SETTING_VPN(setting), key));
}

/* ------------------------------------------------------------------ */
/* Helper service access for the server picker                         */
/* ------------------------------------------------------------------ */

/* One synchronous call to the unprivileged helper. */
static GVariant *
helper_call(GDBusConnection *bus, const char *method, GVariant *args)
{
    GError *error = NULL;
    GVariant *reply;

    reply = g_dbus_connection_call_sync(bus,
                                        "org.freedesktop.NetworkManager.v2ray.Helper",
                                        "/org/freedesktop/NetworkManager/v2ray/Helper",
                                        "org.freedesktop.NetworkManager.v2ray.Helper",
                                        method,
                                        args,
                                        G_VARIANT_TYPE("(s)"),
                                        G_DBUS_CALL_FLAGS_NONE,
                                        60000,
                                        NULL,
                                        &error);
    if (!reply) {
        g_warning("nm-v2ray helper call %s failed: %s", method,
                  error ? error->message : "unknown error");
        g_clear_error(&error);
    }
    return reply;
}

/*
 * Returns the cached subscription as a JSON string. When the cache is empty and
 * a URL is given, the helper refreshes the subscription first. The caller owns
 * the returned string (g_free) and must treat it as untrusted input.
 */
char *
nmv2ray_shim_helper_servers(const char *subscription_id,
                            const char *subscription_url,
                            gboolean allow_refresh)
{
    GError *error = NULL;
    GDBusConnection *bus;
    GVariant *reply;
    const char *json = NULL;
    char *result = NULL;

    if (!subscription_id || !*subscription_id)
        return NULL;

    bus = g_bus_get_sync(G_BUS_TYPE_SYSTEM, NULL, &error);
    if (!bus) {
        g_warning("cannot connect to the system bus: %s", error ? error->message : "unknown");
        g_clear_error(&error);
        return NULL;
    }

    reply = helper_call(bus, "GetServers", g_variant_new("(s)", subscription_id));
    if (!reply) {
        g_object_unref(bus);
        return NULL;
    }
    g_variant_get(reply, "(&s)", &json);
    result = g_strdup(json);
    g_variant_unref(reply);

    if (allow_refresh && g_strcmp0(result, "null") == 0 && subscription_url && *subscription_url) {
        GVariant *refresh = helper_call(bus,
                                        "Refresh",
                                        g_variant_new("(ss)", subscription_id, subscription_url));
        if (refresh)
            g_variant_unref(refresh);

        g_free(result);
        result = NULL;

        reply = helper_call(bus, "GetServers", g_variant_new("(s)", subscription_id));
        if (reply) {
            g_variant_get(reply, "(&s)", &json);
            result = g_strdup(json);
            g_variant_unref(reply);
        }
    }

    g_object_unref(bus);
    return result;
}

/* Returns the probe results as JSON: [{"id": ..., "latency_ms": ...}]. */
char *
nmv2ray_shim_helper_probe(const char *subscription_id)
{
    GError *error = NULL;
    GDBusConnection *bus;
    GVariant *reply;
    const char *json = NULL;
    char *result = NULL;

    if (!subscription_id || !*subscription_id)
        return NULL;

    bus = g_bus_get_sync(G_BUS_TYPE_SYSTEM, NULL, &error);
    if (!bus) {
        g_warning("cannot connect to the system bus: %s", error ? error->message : "unknown");
        g_clear_error(&error);
        return NULL;
    }

    reply = helper_call(bus, "Probe", g_variant_new("(s)", subscription_id));
    if (reply) {
        g_variant_get(reply, "(&s)", &json);
        result = g_strdup(json);
        g_variant_unref(reply);
    }

    g_object_unref(bus);
    return result;
}
