use std::sync::{Arc, Mutex};

use pi_coding_agent::core::event_bus::{EventBus, EventBusController, create_event_bus, create_reloadable_event_bus};
use pi_js_compat::js_json::{JsString, JsValue};

type Handler = Box<dyn Fn(&JsValue) -> Result<(), pi_js_compat::callback_error::CallbackError> + Send + Sync>;

fn recorder() -> (Arc<Mutex<Vec<String>>>, impl Fn(&'static str) -> Handler) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&calls);
    let handler = move |name: &'static str| {
        let calls = Arc::clone(&captured);
        Box::new(move |_data: &JsValue| {
            calls.lock().unwrap().push(name.to_owned());
            Ok(())
        }) as Handler
    };
    (calls, handler)
}

#[test]
fn delivers_emitted_data_to_channel_listeners() {
    let bus = create_event_bus();
    let received = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let _subscription = bus.on_handler(&JsString::from("reload:test"), move |data| {
        sink.lock().unwrap().push(data.clone());
        Ok(())
    });

    assert!(
        bus.emit(
            &JsString::from("reload:test"),
            JsValue::from(serde_json::json!({"count": 2}))
        )
        .is_empty()
    );
    assert!(
        bus.emit(&JsString::from("other"), JsValue::from(serde_json::json!(1)))
            .is_empty()
    );
    assert!(bus.emit(&JsString::from("reload:test"), JsValue::Null).is_empty());

    assert_eq!(
        *received.lock().unwrap(),
        vec![JsValue::from(serde_json::json!({"count": 2})), JsValue::Null]
    );
}

#[test]
fn unsubscribe_removes_only_that_listener() {
    let bus = create_event_bus();
    let (calls, handler) = recorder();
    let first = bus.on_handler(&JsString::from("reload:test"), handler("first"));
    let _second = bus.on_handler(&JsString::from("reload:test"), handler("second"));

    bus.emit(&JsString::from("reload:test"), JsValue::Null);
    first.unsubscribe();
    bus.emit(&JsString::from("reload:test"), JsValue::Null);

    assert_eq!(*calls.lock().unwrap(), vec!["first", "second", "second"]);
}

#[test]
fn reload_removes_the_previous_generation_and_preserves_direct_listeners() {
    let backing_bus = Arc::new(create_event_bus());
    let reloadable = create_reloadable_event_bus(backing_bus.clone());
    let channel = JsString::from("reload:test");
    let (calls, handler) = recorder();
    let _direct = backing_bus.on_handler(&channel, handler("direct"));
    let _previous = reloadable.on(&channel, Arc::from(handler("previous")));

    backing_bus.emit(&channel, JsValue::Null);
    let remove_previous = reloadable.renew();
    let _current = reloadable.on(&channel, Arc::from(handler("current")));
    remove_previous();
    backing_bus.emit(&channel, JsValue::Null);

    assert_eq!(*calls.lock().unwrap(), vec!["direct", "previous", "direct", "current"]);
}

#[test]
fn renewal_does_not_remove_a_direct_listener_after_its_old_extension_unsubscribes() {
    let backing_bus = Arc::new(create_event_bus());
    let reloadable = create_reloadable_event_bus(backing_bus.clone());
    let channel = JsString::from("reload:test");
    let old = reloadable.on(&channel, Arc::new(|_| Ok(())));
    old.unsubscribe();
    let (calls, handler) = recorder();
    let _direct = backing_bus.on_handler(&channel, handler("direct"));

    let remove_previous = reloadable.renew();
    remove_previous();
    remove_previous();
    backing_bus.emit(&channel, JsValue::Null);

    assert_eq!(*calls.lock().unwrap(), vec!["direct"]);
}

#[test]
fn renewal_removes_previous_request_handlers() {
    let backing_bus = Arc::new(create_event_bus());
    let reloadable = create_reloadable_event_bus(backing_bus.clone());
    let channel = JsString::from("reload:request");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let previous_calls = Arc::clone(&calls);
    let _previous = reloadable.on_request(
        &channel,
        Arc::new(move |_| {
            previous_calls.lock().unwrap().push("previous");
            Ok(())
        }),
    );
    let remove_previous = reloadable.renew();
    let current_calls = Arc::clone(&calls);
    let _current = reloadable.on_request(
        &channel,
        Arc::new(move |_| {
            current_calls.lock().unwrap().push("current");
            Ok(())
        }),
    );
    remove_previous();

    let mut request = pi_coding_agent::core::event_bus::EventRequest::new(JsValue::Null);
    backing_bus.emit_request(&channel, &mut request);

    assert_eq!(*calls.lock().unwrap(), vec!["current"]);
}

#[test]
fn clear_drops_every_listener() {
    let bus = create_event_bus();
    let (calls, handler) = recorder();
    let _first = bus.on_handler(&JsString::from("a"), handler("a"));
    let _second = bus.on_handler(&JsString::from("b"), handler("b"));

    bus.clear();
    bus.emit(&JsString::from("a"), JsValue::Null);
    bus.emit(&JsString::from("b"), JsValue::Null);

    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn one_failing_listener_does_not_stop_the_others() {
    let bus = create_event_bus();
    let (calls, handler) = recorder();
    let _before = bus.on_handler(&JsString::from("reload:test"), handler("before"));
    let _failing = bus.on_handler(&JsString::from("reload:test"), |_| {
        Err(JsString::from("handler exploded").into())
    });
    let _after = bus.on_handler(&JsString::from("reload:test"), handler("after"));

    let errors = bus.emit(&JsString::from("reload:test"), JsValue::Null);

    assert_eq!(*calls.lock().unwrap(), vec!["before", "after"]);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].channel, "reload:test");
    assert_eq!(errors[0].error.message, "handler exploded");
}

#[test]
fn listeners_can_unsubscribe_from_inside_a_delivery() {
    let bus = Arc::new(create_event_bus());
    let (calls, handler) = recorder();
    let other = Arc::new(Mutex::new(Some(
        bus.on_handler(&JsString::from("reload:test"), handler("other")),
    )));
    let weak_bus = Arc::downgrade(&bus);
    let subscription = bus.on_handler(&JsString::from("reload:test"), move |_| {
        let unsubscribed = other.lock().unwrap().take().is_some();
        if let Some(bus) = weak_bus.upgrade()
            && !unsubscribed
        {
            let _ = bus.emit(&JsString::from("reload:test"), JsValue::Null);
        }
        Ok(())
    });

    bus.emit(&JsString::from("reload:test"), JsValue::Null);
    subscription.unsubscribe();
    bus.emit(&JsString::from("reload:test"), JsValue::Null);

    assert_eq!(*calls.lock().unwrap(), vec!["other", "other"]);
}

#[test]
fn event_bus_controller_is_an_event_bus() {
    fn takes_bus(_: &dyn EventBus) {}
    let bus: EventBusController = create_event_bus();
    takes_bus(&bus);
}

/// `emitter.emit(channel, data)` passes JS strings through unchanged, including lone surrogates.
#[test]
fn channel_and_payload_keep_raw_utf16_units() {
    let bus = create_event_bus();
    let channel = JsString::from("raw:") + JsString::from_utf16(vec![0xd800]);
    let received = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&received);
    let _subscription = bus.on_handler(&channel, move |data: &JsValue| {
        sink.lock().unwrap().push(data.clone());
        Err(JsString::from_utf16(vec![0x65, 0xdfff]).into())
    });
    let payload = JsValue::object([("text", JsValue::String(JsString::from_utf16(vec![0xdc00, 0x61])))]);

    assert!(
        bus.emit(
            &(JsString::from("raw:") + JsString::from_utf16(vec![0xfffd])),
            payload.clone()
        )
        .is_empty()
    );
    let errors = bus.emit(&channel, payload.clone());

    assert_eq!(*received.lock().unwrap(), vec![payload]);
    assert_eq!(errors[0].channel, channel);
    assert_eq!(errors[0].error.message.units(), [0x65, 0xdfff]);
}

#[tokio::test]
async fn request_claims_run_every_listener_and_last_assignment_wins() {
    use pi_coding_agent::core::event_bus::EventRequest;
    let bus = create_event_bus();
    let channel = JsString::from_utf16(vec![0xd800]);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let sink = calls.clone();
    bus.on_request(
        &channel,
        Arc::new(move |request| {
            sink.lock().unwrap().push("first");
            assert_eq!(request.data, JsValue::String(JsString::from_utf16(vec![0xdc00])));
            request.response = Some(Box::pin(async { Ok(JsValue::String("first".into())) }));
            Ok(())
        }),
    );
    let sink = calls.clone();
    bus.on_handler(&channel, move |_| {
        sink.lock().unwrap().push("ordinary");
        Err(JsString::from_utf16(vec![0xdfff]).into())
    });
    let sink = calls.clone();
    bus.on_request(
        &channel,
        Arc::new(move |request| {
            sink.lock().unwrap().push("last");
            request.response = Some(Box::pin(async {
                Ok(JsValue::String(JsString::from_utf16(vec![0xd801])))
            }));
            Err("claimed then threw".into())
        }),
    );
    let sink = calls.clone();
    bus.on_request(
        &channel,
        Arc::new(move |_| {
            sink.lock().unwrap().push("unclaimed");
            Ok(())
        }),
    );
    let mut request = EventRequest::new(JsValue::String(JsString::from_utf16(vec![0xdc00])));
    let errors = bus.emit_request(&channel, &mut request);
    assert_eq!(*calls.lock().unwrap(), ["first", "ordinary", "last", "unclaimed"]);
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].error.message.units(), [0xdfff]);
    assert_eq!(errors[1].error.message, "claimed then threw");
    assert_eq!(
        request.response.unwrap().await.unwrap(),
        JsValue::String(JsString::from_utf16(vec![0xd801]))
    );
}

#[tokio::test]
async fn requests_preserve_context_unclaimed_and_rejected_futures() {
    use pi_coding_agent::core::event_bus::EventRequest;
    let bus = create_event_bus();
    let channel = JsString::from("request");
    let mut request = EventRequest::new(JsValue::Null);
    assert!(bus.emit_request(&channel, &mut request).is_empty());
    assert!(request.response.is_none());
    let subscription = bus.on_request(
        &channel,
        Arc::new(|request| {
            assert_eq!(*request.context.as_ref().unwrap().downcast_ref::<usize>().unwrap(), 42);
            request.response = Some(Box::pin(async { Err(JsString::from_utf16(vec![0xd800])) }));
            Ok(())
        }),
    );
    request.context = Some(Arc::new(42_usize));
    assert!(bus.emit_request(&channel, &mut request).is_empty());
    assert_eq!(request.response.take().unwrap().await.unwrap_err().units(), [0xd800]);
    subscription.unsubscribe();
    assert!(bus.emit_request(&channel, &mut request).is_empty());
    assert!(request.response.is_none());
}

#[test]
fn event_bus_retains_original_error_brand_and_raw_rejections() {
    use pi_js_compat::{
        abort::AbortReason,
        callback_error::CallbackError,
        js_json,
        node_error::{NativeErrorClass, NativeNodeError},
    };
    let raw = JsString::from_utf16(vec![0xd800]);
    let channel = JsString::from("event-") + &raw;
    let cases = [
        AbortReason::Error(
            NativeNodeError::from_constructor(NativeErrorClass::TypeError, raw.clone())
                .with_property("code", js_json!("E_FIXTURE")),
        ),
        AbortReason::Value(js_json!(raw)),
        AbortReason::Value(JsValue::Null),
        AbortReason::Value(js_json!({"message":raw,"code":"not-an-Error"})),
    ];
    for reason in cases {
        let bus = create_event_bus();
        let rejection = reason.clone();
        let _subscription = bus.on_handler(&channel, move |_| Err(CallbackError::from_rejection(rejection.clone())));
        let (calls, handler) = recorder();
        let _later = bus.on_handler(&channel, handler("later"));
        let failures = bus.emit(&channel, JsValue::Null);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].channel, channel);
        assert_eq!(failures[0].error.thrown_value(), reason);
        assert_eq!(*calls.lock().unwrap(), ["later"]);
    }
}
