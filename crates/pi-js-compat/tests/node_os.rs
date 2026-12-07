use nix::unistd::{Uid, User};
use pi_js_compat::{
    js_json::{JsString, JsValueParts},
    node_error::NativeErrorClass,
    node_os::{homedir, homedir_system_error},
};
use std::{ffi::OsString, os::unix::ffi::OsStringExt, process::Command};

#[test]
fn homedir_uses_home_when_present_and_passwd_when_unset() {
    let user = User::from_uid(Uid::effective())
        .unwrap()
        .expect("passwd entry for test user");
    let passwd_home = user.dir.to_string_lossy();
    for (home, expected) in [
        (Some(OsString::from("/tmp/native-home")), "/tmp/native-home"),
        (Some(OsString::new()), ""),
        (None, passwd_home.as_ref()),
        (Some(OsString::from_vec(b"/tmp/\xff\xed\xa0\x80".to_vec())), "/tmp/����"),
    ] {
        let mut native = Command::new(std::env::current_exe().unwrap());
        native.args(["--ignored", "--exact", "homedir_child", "--nocapture"]);
        native.env("USERPROFILE", "/not-the-posix-home");
        if let Some(home) = &home {
            native.env("HOME", home);
        } else {
            native.env_remove("HOME");
        }
        let output = native.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let result = stdout.lines().find_map(|line| line.strip_prefix("RESULT:")).unwrap();
        let expected: Vec<u16> = expected.encode_utf16().collect();
        assert_eq!(result, serde_json::to_string(&expected).unwrap(), "HOME {home:?}");
    }
}
#[test]
#[ignore = "isolated environment child"]
fn homedir_child() {
    println!("RESULT:{}", serde_json::to_string(homedir().unwrap().units()).unwrap());
}

#[test]
fn homedir_system_error_preserves_binding_context() {
    for (errno, code, description, message) in [
        (
            -5,
            "EIO",
            "i/o error",
            "A system error occurred: uv_os_homedir returned EIO (i/o error)",
        ),
        (
            -2,
            "ENOENT",
            "no such file or directory",
            "A system error occurred: uv_os_homedir returned ENOENT (no such file or directory)",
        ),
    ] {
        let expected = serde_json::json!({
            "text": format!("SystemError [ERR_SYSTEM_ERROR]: {message}"),
            "message": message,
            "code": "ERR_SYSTEM_ERROR",
            "info": {"errno": errno, "code": code, "message": description, "syscall": "uv_os_homedir"},
            "errno": errno,
            "syscall": "uv_os_homedir",
        });
        let error = homedir_system_error(errno, code, description);
        assert_eq!(error.constructor_class(), NativeErrorClass::SystemError);
        let JsValueParts::Object(value) = error.value().into_parts() else {
            panic!()
        };
        let mut actual = serde_json::Map::new();
        for key in ["message", "code", "info", "errno", "syscall"] {
            actual.insert(
                key.into(),
                serde_json::from_str(&pi_js_compat::js_json::stringify_lossless(
                    value.get(&JsString::from(key)).unwrap(),
                ))
                .unwrap(),
            );
        }
        actual.insert(
            "text".into(),
            serde_json::Value::String(pi_js_compat::js_json::encode_node_utf8(&error.string_value())),
        );
        assert_eq!(serde_json::Value::Object(actual), expected);
    }
}
