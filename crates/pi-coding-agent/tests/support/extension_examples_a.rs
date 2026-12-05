use serde_json::Value;
use std::sync::{Arc, Mutex};

pub type Trace = Arc<Mutex<Vec<Value>>>;
