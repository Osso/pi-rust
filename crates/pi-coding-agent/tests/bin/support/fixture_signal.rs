use pi_js_compat::js_json::JsString;

#[cfg(unix)]
pub use rustix::process::Signal;
#[cfg(windows)]
pub type Signal = std::convert::Infallible;

#[cfg(unix)]
pub fn parse(signal: &JsString) -> Signal {
    match signal {
        signal if signal == "SIGINT" => Signal::INT,
        signal if signal == "SIGTERM" => Signal::TERM,
        signal if signal == "SIGHUP" => Signal::HUP,
        _ => panic!("unsupported fixture signal"),
    }
}

#[cfg(windows)]
pub fn parse(_: &JsString) -> Signal {
    panic!("earlySignal requires Unix signals")
}

#[cfg(unix)]
pub fn raise(signal: Signal) {
    let pid = rustix::process::Pid::from_raw(std::process::id() as i32).unwrap();
    rustix::process::kill_process(pid, signal).unwrap();
}

#[cfg(windows)]
pub fn raise(signal: Signal) {
    match signal {}
}
