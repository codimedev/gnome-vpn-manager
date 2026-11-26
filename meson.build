project('gnome-wireguard-manager', version: '0.1.0', meson_version: '>=0.61')

if get_option('daemon') or get_option('settings')
  cargo = find_program('cargo')
  shell = find_program('sh')
  rust_manifest = meson.project_source_root() / 'Cargo.toml'
  target_dir = meson.project_build_root() / 'cargo-target'
endif

if get_option('daemon')
  daemon = 'vpn-manager-daemon'
  custom_target(daemon,
    output: daemon,
    command: [shell, files('data/build-rust.sh'), cargo, rust_manifest, target_dir, daemon, '@OUTPUT@'],
    build_always_stale: true,
    install: true,
    install_dir: get_option('bindir'),
  )

  unit_dir = get_option('systemd_unit_dir')
  if unit_dir == ''
    systemd = dependency('systemd', required: false)
    unit_dir = systemd.get_variable(pkgconfig: 'systemdsystemunitdir', default_value: '/usr/lib/systemd/system')
  endif

  configure_file(
    input: 'data/systemd/vpn-manager.service.in',
    output: 'vpn-manager.service',
    configuration: {'DAEMON': get_option('prefix') / get_option('bindir') / daemon},
    install_dir: unit_dir,
  )
  install_data('data/dbus/io.github.gnomewireguard.Manager.service',
    install_dir: get_option('datadir') / 'dbus-1/system-services')
  install_data('data/dbus/io.github.gnomewireguard.Manager.conf',
    install_dir: get_option('datadir') / 'dbus-1/system.d')
  install_data('data/polkit/io.github.gnomewireguard.policy',
    install_dir: get_option('datadir') / 'polkit-1/actions')
endif

if get_option('settings')
  settings = 'vpn-manager-settings'
  custom_target(settings,
    output: settings,
    command: [shell, files('data/build-rust.sh'), cargo, rust_manifest, target_dir, settings, '@OUTPUT@'],
    build_always_stale: true,
    install: true,
    install_dir: get_option('bindir'),
  )
  install_data('data/desktop/io.github.gnomewireguard.Settings.desktop',
    install_dir: get_option('datadir') / 'applications')
endif

if get_option('extension')
  install_data('src/extension/extension.js', 'src/extension/metadata.json',
    install_dir: get_option('datadir') / 'gnome-shell/extensions/wireguard-manager@gnomewireguard.github.io')
endif
