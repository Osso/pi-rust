use pi_coding_agent::config::ConfigError;
use pi_js_compat::node_error::NativeNodeError;
use std::error::Error;

#[test]
fn config_error_preserves_the_supplied_system_error_source() {
    let original = pi_js_compat::node_os::homedir_system_error(-5, "EIO", "i/o error");
    let error = ConfigError::from(original.clone());
    assert_eq!(error.native_error(), Some(&original));
    assert_eq!(
        error.source().unwrap().downcast_ref::<NativeNodeError>(),
        Some(&original)
    );
    assert_eq!(error.label(), "SystemError");
}
