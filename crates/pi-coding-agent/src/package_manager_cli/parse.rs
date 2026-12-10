//! Package and config command usage, help text and argument parsing into `PackageCommandOptions` and update targets.

use super::*;

/// `getPackageCommandUsage`.
pub fn package_command_usage(command: PackageCommand) -> JsString {
    let app_name = app_name();
    match command {
        PackageCommand::Install => {
            pi_js_compat::js_format!("{} install <source> [-l] [--approve|--no-approve]", app_name)
        }
        PackageCommand::Remove => {
            pi_js_compat::js_format!("{} remove <source> [-l] [--approve|--no-approve]", app_name)
        }
        PackageCommand::Update => pi_js_compat::js_format!(
            "{} update [source|self|pi] [--self|--extensions|--all] [--extension <source>] [--approve|--no-approve] [--force]",
            app_name
        ),
        PackageCommand::List => pi_js_compat::js_format!("{} list [--approve|--no-approve]", app_name),
    }
}

/// `printPackageCommandHelp` text, including the trailing newline from `console.log`.
pub fn package_command_help(command: PackageCommand) -> JsString {
    let chalk = Chalk::stdout();
    let usage = package_command_usage(command);
    let body = match command {
        PackageCommand::Install => install_help_body(usage),
        PackageCommand::Remove => remove_help_body(usage),
        PackageCommand::Update => update_help_body(usage),
        PackageCommand::List => list_help_body(usage),
    };
    chalk.bold("Usage:") + "\n  " + body
}

fn install_help_body(usage: JsString) -> JsString {
    let app_name = app_name();
    let config_dir_name = config_dir_name();
    pi_js_compat::js_format!(
        "{}

Install a package and add it to settings.

Options:
  -l, --local       Install project-locally ({}/settings.json)
  -a, --approve     Trust project-local files for this command
  -na, --no-approve Ignore project-local files for this command

Examples:
  {} install npm:@foo/bar
  {} install git:github.com/user/repo
  {} install git:git@github.com:user/repo
  {} install https://github.com/user/repo
  {} install ssh://git@github.com/user/repo
  {} install ./local/path
",
        usage,
        config_dir_name,
        app_name,
        app_name,
        app_name,
        app_name,
        app_name,
        app_name
    )
}

fn remove_help_body(usage: JsString) -> JsString {
    let app_name = app_name();
    let config_dir_name = config_dir_name();
    pi_js_compat::js_format!(
        "{}

Remove a package and its source from settings.
Alias: {} uninstall <source> [-l]

Options:
  -l, --local       Remove from project settings ({}/settings.json)
  -a, --approve     Trust project-local files for this command
  -na, --no-approve Ignore project-local files for this command

Examples:
  {} remove npm:@foo/bar
  {} uninstall npm:@foo/bar
",
        usage,
        app_name,
        config_dir_name,
        app_name,
        app_name
    )
}

fn update_help_body(usage: JsString) -> JsString {
    let app_name = app_name();
    pi_js_compat::js_format!(
        "{}

Update pi and installed packages.

Options:
  --self                  Update pi only (default when no target is given)
  --extensions            Update installed packages only
  --all                   Update pi and installed packages
  --extension <source>    Update one package only
  -a, --approve           Trust project-local files for this command
  -na, --no-approve       Ignore project-local files for this command
  --force                 Reinstall pi even if the current version is latest

Short forms:
  {} update                Update pi only
  {} update --all          Update pi and all extensions
  {} update <source>       Update one package
  {} update pi             Update pi only (self works as alias to pi)
",
        usage,
        app_name,
        app_name,
        app_name,
        app_name
    )
}

fn list_help_body(usage: JsString) -> JsString {
    pi_js_compat::js_format!(
        "{}

List installed packages from user and project settings.

Options:
  -a, --approve      Trust project-local files for this command
  -na, --no-approve  Ignore project-local files for this command
",
        usage
    )
}

/// `parsePackageCommand`.
pub fn parse_package_command(args: &[JsString]) -> Option<PackageCommandOptions> {
    let (raw_command, rest) = args.split_first()?;
    let command_tag = match raw_command.to_utf8() {
        Ok(tag) => tag,
        Err(_) => return None,
    };
    let command = match command_tag.as_str() {
        "uninstall" => PackageCommand::Remove,
        "install" => PackageCommand::Install,
        "remove" => PackageCommand::Remove,
        "update" => PackageCommand::Update,
        "list" => PackageCommand::List,
        _ => return None,
    };

    let mut options = PackageCommandOptions {
        command,
        source: None,
        update_target: None,
        show_extensions_skipped_note: false,
        local: false,
        force: false,
        project_trust_override: None,
        help: false,
        invalid_option: None,
        invalid_argument: None,
        missing_option_value: None,
        conflicting_options: None,
    };
    let update_flags = parse_package_options(command, rest, &mut options);

    options.source = options.source.filter(|source| !source.is_empty());
    if command == PackageCommand::Update {
        resolve_update_target(&mut options, update_flags);
    }
    Some(options)
}

fn parse_package_options(
    command: PackageCommand,
    rest: &[JsString],
    options: &mut PackageCommandOptions,
) -> UpdateFlags {
    let mut flags = UpdateFlags {
        self_flag: false,
        extensions_flag: false,
        all_flag: false,
        extension_flag_source: None,
    };
    let mut index = 0;
    while index < rest.len() {
        let arg = &rest[index];
        let flag = arg.to_utf8().ok();
        match flag.as_deref() {
            Some("-h" | "--help") => options.help = true,
            Some("-l" | "--local") => {
                if matches!(command, PackageCommand::Install | PackageCommand::Remove) {
                    options.local = true;
                } else {
                    set_once(&mut options.invalid_option, arg);
                }
            }
            Some("--self") => flags.self_flag |= accept_update_only_flag(command, arg, options),
            Some("--extensions") => flags.extensions_flag |= accept_update_only_flag(command, arg, options),
            Some("--all") => flags.all_flag |= accept_update_only_flag(command, arg, options),
            Some("--approve" | "-a") => options.project_trust_override = Some(true),
            Some("--no-approve" | "-na") => options.project_trust_override = Some(false),
            Some("--force") => options.force |= accept_update_only_flag(command, arg, options),
            Some("--extension") => {
                index += parse_extension_flag(command, arg, rest.get(index + 1), &mut flags, options);
            }
            _ if arg.starts_with('-') => set_once(&mut options.invalid_option, arg),
            _ if options.source.as_ref().is_none_or(JsString::is_empty) => options.source = Some(arg.to_owned()),
            _ => set_once(&mut options.invalid_argument, arg),
        }
        index += 1;
    }
    flags
}

/// Returns whether an `update`-only flag applies; other commands record it as invalid.
fn accept_update_only_flag(command: PackageCommand, arg: &JsString, options: &mut PackageCommandOptions) -> bool {
    if command == PackageCommand::Update {
        return true;
    }
    set_once(&mut options.invalid_option, arg);
    false
}

/// Parses `--extension <source>`; returns how many following arguments it consumed.
fn parse_extension_flag(
    command: PackageCommand,
    arg: &JsString,
    value: Option<&JsString>,
    flags: &mut UpdateFlags,
    options: &mut PackageCommandOptions,
) -> usize {
    if command != PackageCommand::Update {
        set_once(&mut options.invalid_option, arg);
        return 0;
    }
    if value.is_none_or(|value| value.is_empty() || value.starts_with('-')) {
        set_once(&mut options.missing_option_value, arg);
        return 0;
    }
    if flags.extension_flag_source.is_some() {
        set_once(
            &mut options.conflicting_options,
            "--extension can only be provided once",
        );
    } else {
        flags.extension_flag_source = value.cloned();
    }
    1
}

struct UpdateFlags {
    self_flag: bool,
    extensions_flag: bool,
    all_flag: bool,
    extension_flag_source: Option<JsString>,
}

fn resolve_update_target(options: &mut PackageCommandOptions, flags: UpdateFlags) {
    if flags.all_flag && (flags.self_flag || flags.extensions_flag || flags.extension_flag_source.is_some()) {
        set_once(
            &mut options.conflicting_options,
            "--all cannot be combined with --self, --extensions, or --extension",
        );
    }
    if flags.all_flag && options.source.is_some() {
        set_once(
            &mut options.conflicting_options,
            "--all cannot be combined with a positional source",
        );
    }

    options.update_target = Some(select_update_target(options, flags));
}

fn select_update_target(options: &mut PackageCommandOptions, flags: UpdateFlags) -> UpdateTarget {
    let has_flag = flags.self_flag || flags.extensions_flag || flags.all_flag;
    if let Some(extension_source) = flags.extension_flag_source {
        if has_flag {
            set_once(
                &mut options.conflicting_options,
                "--extension cannot be combined with --self, --extensions, or --all",
            );
        }
        if options.source.is_some() {
            set_once(
                &mut options.conflicting_options,
                "--extension cannot be combined with a positional source",
            );
        }
        return UpdateTarget::Extensions {
            source: Some(extension_source),
        };
    }
    if let Some(source) = options.source.clone() {
        return select_positional_update_target(options, &flags, source);
    }
    select_flag_update_target(options, &flags)
}

fn select_positional_update_target(
    options: &mut PackageCommandOptions,
    flags: &UpdateFlags,
    source: JsString,
) -> UpdateTarget {
    if source == "self" || source == "pi" {
        return if flags.extensions_flag {
            UpdateTarget::All
        } else {
            UpdateTarget::SelfUpdate
        };
    }
    if flags.self_flag || flags.extensions_flag || flags.all_flag {
        set_once(
            &mut options.conflicting_options,
            "positional update targets cannot be combined with --self, --extensions, or --all",
        );
    }
    UpdateTarget::Extensions { source: Some(source) }
}

fn select_flag_update_target(options: &mut PackageCommandOptions, flags: &UpdateFlags) -> UpdateTarget {
    match (flags.all_flag, flags.self_flag, flags.extensions_flag) {
        (true, _, _) | (_, true, true) => UpdateTarget::All,
        (_, true, _) => UpdateTarget::SelfUpdate,
        (_, _, true) => UpdateTarget::Extensions { source: None },
        _ => {
            options.show_extensions_skipped_note = true;
            UpdateTarget::SelfUpdate
        }
    }
}

fn set_once(slot: &mut Option<JsString>, value: impl Into<JsString>) {
    if slot.is_none() {
        *slot = Some(value.into());
    }
}

pub fn update_target_includes_self(target: &UpdateTarget) -> bool {
    matches!(target, UpdateTarget::All | UpdateTarget::SelfUpdate)
}

pub fn update_target_includes_extensions(target: &UpdateTarget) -> bool {
    matches!(target, UpdateTarget::All | UpdateTarget::Extensions { .. })
}
