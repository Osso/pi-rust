use crate::shared_oracle as oracle;
use pi_coding_agent::modes::interactive::components::countdown_timer::CountdownTimer;
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_tui::Component;
use pi_tui::components::loader::{Loader, LoaderIndicatorOptions};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[test]
fn countdown_and_retry_preserve_all_javascript_number_values() {
    let mut oracle = oracle::TsOracle::spawn("interactive-components-oracle.ts", "packages/coding-agent/src");
    for (delay, attempt, max_attempts) in [
        ("2500", "1", "3"),
        ("1000.5", "1.5", "3.75"),
        ("0", "-0", "0"),
        ("-0.5", "-1.5", "-3.25"),
        ("-1500", "NaN", "Infinity"),
        ("NaN", "Infinity", "-Infinity"),
        ("Infinity", "1e21", "1e-7"),
        ("-Infinity", "-1e21", "-1e-7"),
        ("9007199254740992000", "9007199254740992", "9007199254740991"),
    ] {
        let delay_ms = delay.parse::<f64>().unwrap();
        let attempt_number = attempt.parse::<f64>().unwrap();
        let max_attempts_number = max_attempts.parse::<f64>().unwrap();
        let cancel_hint = JsString::from("esc");
        let expected = oracle.request(&json!({
            "id": 1,
            "module": "modes/interactive/components/countdown-timer.ts",
            "operation": "numericCountdown",
            "delay": delay,
            "attempt": attempt,
            "maxAttempts": max_attempts,
            "cancelHint": cancel_hint,
            "width": 100,
        }));
        assert_eq!(expected["ok"], true, "{expected}");

        let ticks = Rc::new(RefCell::new(Vec::new()));
        let tick_values = ticks.clone();
        let expired = Rc::new(Cell::new(0));
        let expirations = expired.clone();
        let requests = Rc::new(Cell::new(0));
        let count = requests.clone();
        let render: Rc<dyn Fn()> = Rc::new(move || count.set(count.get() + 1));
        let retry_message = {
            let cancel_hint = cancel_hint.clone();
            Rc::new(move |seconds: f64| {
                js_format!(
                    "Retrying ({}/{}) in {}s... ({} to cancel)",
                    pi_js_compat::number::js_number_to_string(attempt_number),
                    pi_js_compat::number::js_number_to_string(max_attempts_number),
                    pi_js_compat::number::js_number_to_string(seconds),
                    cancel_hint
                )
            })
        };
        let loader = Rc::new(RefCell::new(Loader::new(
            render.clone(),
            Rc::new(|text: &JsString| JsString::from("<") + text + ">"),
            Rc::new(|text: &JsString| JsString::from("[") + text + "]"),
            retry_message((delay_ms / 1000.0).ceil()),
            Some(LoaderIndicatorOptions {
                frames: Some(Vec::new()),
                interval_ms: None,
            }),
        )));
        let tick_loader = loader.clone();
        let tick_message = retry_message.clone();
        let mut timer = CountdownTimer::new(
            delay_ms,
            Some(render),
            Rc::new(move |seconds: f64| {
                tick_values
                    .borrow_mut()
                    .push(if seconds == 0.0 && seconds.is_sign_negative() {
                        "-0".to_owned()
                    } else {
                        pi_js_compat::number::js_number_to_string(seconds)
                    });
                tick_loader.borrow_mut().set_message(tick_message(seconds));
            }),
            Rc::new(move || expirations.set(expirations.get() + 1)),
        );
        let mut frames = vec![loader.borrow_mut().render(100)];
        let mut active =
            vec![usize::from(timer.next_deadline().is_some()) + usize::from(loader.borrow().next_deadline().is_some())];
        for _ in 0..3 {
            if let Some(deadline) = timer.next_deadline() {
                timer.poll(deadline);
            }
            frames.push(loader.borrow_mut().render(100));
            active.push(
                usize::from(timer.next_deadline().is_some()) + usize::from(loader.borrow().next_deadline().is_some()),
            );
        }
        timer.dispose();
        loader.borrow_mut().stop();
        let retired =
            usize::from(timer.next_deadline().is_some()) + usize::from(loader.borrow().next_deadline().is_some());
        let actual = json!({
            "ticks": *ticks.borrow(),
            "expired": expired.get(),
            "requests": requests.get(),
            "frames": frames,
            "active": active,
            "retired": retired,
        });
        assert_eq!(
            actual, expected["output"],
            "delay={delay} attempt={attempt} maxAttempts={max_attempts}"
        );
    }
}
