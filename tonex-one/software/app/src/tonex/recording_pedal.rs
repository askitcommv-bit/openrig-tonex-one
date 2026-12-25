//! A pedal for tests that only writes down what it is sent.

use super::*;
use std::sync::Mutex;

/// Every message sent to the pedal, in order.
pub(super) type Sent = Arc<Mutex<Vec<Vec<u8>>>>;

struct Backend(Sent);
struct Out(Sent);

impl openrig_midi::OutputPort for Out {
    fn send(&mut self, b: &[u8]) -> bool {
        self.0.lock().unwrap().push(b.to_vec());
        true
    }
}

impl openrig_midi::Backend for Backend {
    fn inputs(&mut self) -> Vec<(String, String)> {
        vec![("in".into(), "ToneX One".into())]
    }
    fn outputs(&mut self) -> Vec<(String, String)> {
        vec![("out".into(), "ToneX One".into())]
    }
    fn open_input(&mut self, _: &str, _: openrig_midi::InputSink) -> Result<openrig_midi::InputConnection, String> {
        Ok(Box::new(()))
    }
    fn open_output(&mut self, _: &str) -> Result<Box<dyn openrig_midi::OutputPort>, String> {
        Ok(Box::new(Out(Arc::clone(&self.0))))
    }
}

pub(super) fn connect() -> (TonexMidi, Sent) {
    let sent = Sent::default();
    let dev = TonexMidi::connect_via(&mut Backend(Arc::clone(&sent)), Arc::new(|| {}), "test").expect("recording pedal");
    (dev, sent)
}
