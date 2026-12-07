//! Package-manager probes: command output, global package roots, path comparison and write-access checks for self-update.

use super::*;

/// `readCommandOutput`: package-manager probes inherit the install context's `PATH`.
/// Node encodes argv to UTF-8 at the spawn boundary and decodes stdout as UTF-8.
pub(super) fn read_command_output(
    context: &InstallContext,
    command: &JsString,
    args: &[JsString],
    require_success: bool,
) -> Result<Option<JsString>, ConfigError> {
    pi_js_compat::node_child_process::validate_spawn_arguments(command, args)
        .map_err(|error| ConfigError::from(*error))?;
    let mut builder = pi_js_compat::node_child_process::node_command(encode_node_utf8(command));
    builder
        .args(args.iter().map(encode_node_utf8))
        .stdin(std::process::Stdio::null());
    if let Some(path) = &context.path_env {
        builder.env("PATH", path);
    }
    let output = match builder.output() {
        Ok(output) => output,
        Err(error) if require_success => {
            let reason = node_spawn_error_message("spawnSync", command, &error);
            return Err(command_failure(command, args, &reason));
        }
        Err(_) => return Ok(None),
    };
    if output.status.success() {
        let stdout = JsString::from(String::from_utf8_lossy(&output.stdout).as_ref()).trim();
        return Ok((!stdout.is_empty()).then_some(stdout));
    }
    if !require_success {
        return Ok(None);
    }
    let stderr = JsString::from(String::from_utf8_lossy(&output.stderr).as_ref()).trim();
    let reason = if !stderr.is_empty() {
        stderr
    } else {
        match output.status.code() {
            Some(code) => js_format!("exit code {}", code),
            None => "exit code unknown".into(),
        }
    };
    Err(command_failure(command, args, &reason))
}

/// ``Failed to run ${[command, ...args].join(" ")}: ${reason}``.
fn command_failure(command: &JsString, args: &[JsString], reason: &JsString) -> ConfigError {
    let words = [std::slice::from_ref(command), args].concat();
    ConfigError::new(js_format!("Failed to run {}: {}", JsString::join(&words, " "), reason))
}

/// `getInferredNpmInstall`: `<prefix>/lib/node_modules/<package>` implies `--prefix <prefix>`.
pub(super) fn get_inferred_npm_install(context: &InstallContext) -> Option<(String, String)> {
    let package_dir = context.package_dir_string();
    let windows = context.is_windows() || package_dir.contains('\\');
    let flavor = PathFlavor { windows };
    let parent = flavor.dirname(&package_dir);
    let root =
        if flavor.basename(&parent).starts_with('@') && flavor.basename(&flavor.dirname(&parent)) == "node_modules" {
            flavor.dirname(&parent)
        } else if flavor.basename(&parent) == "node_modules" {
            parent
        } else {
            return None;
        };
    let root_parent = flavor.dirname(&root);
    if flavor.basename(&root_parent) != "lib" {
        return None;
    }
    Some((root, flavor.dirname(&root_parent)))
}

/// `join(homedir(), ".bun", "install", "global", "node_modules")` plus the root beside `bun pm bin -g`.
fn bun_global_package_roots(
    context: &InstallContext,
    command: &JsString,
    npm_args: Vec<JsString>,
    require_success: bool,
) -> Result<Vec<JsString>, ConfigError> {
    let bun_bin = read_command_output(
        context,
        command,
        &[npm_args, js_strings(&["pm", "bin", "-g"])].concat(),
        require_success,
    )?;
    let mut roots = vec![node_join(
        context.home.display().to_string(),
        ".bun/install/global/node_modules",
    )];
    if let Some(bun_bin) = bun_bin {
        roots.push(node_join(node_dirname(bun_bin), "install/global/node_modules"));
    }
    Ok(roots)
}

fn npm_global_package_roots(
    context: &InstallContext,
    npm_command: Option<&[JsString]>,
) -> Result<Vec<JsString>, ConfigError> {
    let configured = npm_command.is_some_and(|args| !args.is_empty());
    let (command, npm_args) = split_npm_command(npm_command);
    if configured && command == "bun" {
        return bun_global_package_roots(context, &command, npm_args, true);
    }
    let root = read_command_output(
        context,
        &command,
        &[npm_args, js_strings(&["root", "-g"])].concat(),
        configured,
    )?;
    let inferred = if configured {
        None
    } else {
        get_inferred_npm_install(context)
    };
    Ok([root, inferred.map(|(root, _)| JsString::from(root))]
        .into_iter()
        .flatten()
        .collect())
}

fn get_global_package_roots(
    context: &InstallContext,
    method: InstallMethod,
    npm_command: Option<&[JsString]>,
) -> Result<Vec<JsString>, ConfigError> {
    match method {
        InstallMethod::Npm => npm_global_package_roots(context, npm_command),
        InstallMethod::Pnpm => {
            if let Some(root) = read_command_output(context, &"pnpm".into(), &js_strings(&["root", "-g"]), false)? {
                return Ok(vec![root.clone(), node_dirname(root)]);
            }
            Ok(pnpm_global_path(&context.package_dir_string())
                .map(JsString::from)
                .into_iter()
                .collect())
        }
        InstallMethod::Yarn => {
            let directory = read_command_output(context, &"yarn".into(), &js_strings(&["global", "dir"]), false)?;
            Ok(directory
                .map(|directory| vec![directory.clone(), node_join(directory, "node_modules")])
                .unwrap_or_default())
        }
        InstallMethod::Bun => bun_global_package_roots(context, &"bun".into(), Vec::new(), false),
        InstallMethod::BunBinary | InstallMethod::Unknown => Ok(Vec::new()),
    }
}

/// `isManagedByGlobalPackageManager`: the package directory lives under a global package root.
/// A required package-manager probe failure throws, as in the source.
pub(super) fn is_managed_by_global_package_manager(
    context: &InstallContext,
    method: InstallMethod,
    npm_command: Option<&[JsString]>,
) -> Result<bool, ConfigError> {
    let package_dirs = [
        Some(JsString::from(context.package_dir_string())),
        get_entrypoint_package_dir(context),
    ];
    let mut package_dir_candidates = Vec::new();
    for directory in package_dirs.into_iter().flatten() {
        package_dir_candidates.extend(path_comparison_candidates(&directory)?);
    }
    let separator = JsString::from(std::path::MAIN_SEPARATOR);
    for root in get_global_package_roots(context, method, npm_command)? {
        for normalized_root in path_comparison_candidates(&root)? {
            let root_prefix = if normalized_root.ends_with(separator.clone()) {
                normalized_root
            } else {
                normalized_root + separator.clone()
            };
            if package_dir_candidates
                .iter()
                .any(|package_dir| package_dir.starts_with(root_prefix.clone()))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn path_comparison_candidates(path: &JsString) -> Result<Vec<JsString>, ConfigError> {
    let mut candidates = Vec::new();
    for resolve_symlinks in [false, true] {
        if let Some(candidate) = normalize_existing_path_for_comparison(path, resolve_symlinks)?
            && !candidates.contains(&candidate)
        {
            candidates.push(candidate);
        }
    }
    Ok(candidates)
}

/// `resolve(path)` (which reads `process.cwd()` and throws when it is gone), then `realpathSync`.
fn normalize_existing_path_for_comparison(
    path: &JsString,
    resolve_symlinks: bool,
) -> Result<Option<JsString>, ConfigError> {
    let resolved = node_resolve("", path).map_err(ConfigError::from)?;
    let fs_path = encode_node_utf8(&resolved);
    if !Path::new(&fs_path).exists() {
        return Ok(None);
    }
    let mut normalized = resolved;
    if resolve_symlinks {
        let Ok(real) = std::fs::canonicalize(&fs_path) else {
            return Ok(None);
        };
        normalized = JsString::from(real.to_string_lossy().as_ref());
    }
    if cfg!(windows) {
        normalized = normalized.to_lowercase();
    }
    Ok(Some(normalized))
}

/// `getEntrypointPackageDir`: walk up from `process.argv[1]` to the nearest `package.json`.
fn get_entrypoint_package_dir(context: &InstallContext) -> Option<JsString> {
    let entrypoint = context.entrypoint.as_deref().filter(|value| !value.is_empty())?;
    let mut directory = node_dirname(entrypoint);
    while directory != node_dirname(&directory) {
        if exists_sync(&node_join(&directory, "package.json")) {
            return Some(directory);
        }
        directory = node_dirname(directory);
    }
    None
}

/// `isSelfUpdatePathWritable`: both the package directory and its parent accept writes.
pub(super) fn is_self_update_path_writable(context: &InstallContext) -> bool {
    let parent = node_dirname(context.package_dir_string());
    is_writable(&context.package_dir) && is_writable(Path::new(&encode_node_utf8(&parent)))
}

fn is_writable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
    }
    #[cfg(not(unix))]
    {
        std::fs::metadata(path)
            .map(|metadata| !metadata.permissions().readonly())
            .unwrap_or(false)
    }
}

/// `dirname(dirname(packageDir))` when the package sits under `<...>/global/<name>/.pnpm/`.
pub(super) fn pnpm_global_path(package_dir: &str) -> Option<String> {
    let regex = regex::Regex::new(r"^(.*[\\/]global[\\/][^\\/]+)[\\/]\.pnpm[\\/]").ok()?;
    regex
        .captures(package_dir)
        .and_then(|captures| captures.get(1))
        .map(|matched| matched.as_str().to_owned())
}
