//! Linux (and other Unix) crypto for sign-in: `/dev/urandom` and a small SHA-256 for PKCE, and
//! the desktop keyring (freedesktop Secret Service over D-Bus: GNOME Keyring, KWallet, KeePassXC)
//! in place of DPAPI. Like macOS, `protect` puts the sign-in in the keyring and returns a short
//! marker for the token file; `unprotect` reads the item back when it sees that marker. With no
//! keyring, `protect` returns `None`: the sign-in is then kept for this session only, never
//! written to disk in the clear.

use std::io::Read;

/// What the token file holds: the secret itself is in the keyring.
const MARKER: &[u8] = b"openrig-secret-service:v1";
const LABEL: &str = "OpenRig · TONE3000 sign-in";

pub fn random(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut v))
        .expect("reading /dev/urandom failed");
    v
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64).wrapping_mul(8)).to_be_bytes());
    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

/// Stores the sign-in in the keyring; returns what the token file should hold.
pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
    let keyring = keyring::Keyring::open().ok()?;
    keyring.store(LABEL, data).ok()?.then(|| MARKER.to_vec())
}

pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    if data != MARKER {
        return None;
    }
    keyring::Keyring::open().ok()?.lookup().ok()?
}

pub fn forget() {
    std::thread::spawn(|| {
        if let Ok(keyring) = keyring::Keyring::open() {
            let _ = keyring.clear();
        }
    });
}

/// The token file only holds the marker; the secret's presence is decided by the file alone,
/// so nothing touches the keyring (which could prompt to unlock it) just to show "signed in".
pub fn saved_without_unlocking(sealed: &[u8]) -> Option<bool> {
    Some(sealed == MARKER)
}

/// A minimal blocking client for the freedesktop Secret Service API
/// (https://specifications.freedesktop.org/secret-service-spec/latest/).
mod keyring {
    use std::collections::HashMap;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    const BUS: &str = "org.freedesktop.secrets";
    const SERVICE_PATH: &str = "/org/freedesktop/secrets";
    const SERVICE: &str = "org.freedesktop.Secret.Service";
    const COLLECTION: &str = "org.freedesktop.Secret.Collection";
    const ITEM: &str = "org.freedesktop.Secret.Item";
    const PROMPT: &str = "org.freedesktop.Secret.Prompt";

    /// (session, parameters, value, content type), the spec's `Secret` struct.
    type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

    fn attributes() -> HashMap<&'static str, &'static str> {
        HashMap::from([("service", "fun.askit.openrig.tone3000"), ("account", "sign-in")])
    }

    fn no_prompt(path: &OwnedObjectPath) -> bool {
        path.as_str() == "/"
    }

    pub struct Keyring {
        conn: Connection,
        session: OwnedObjectPath,
    }

    impl Keyring {
        /// Connects to the session bus and opens a "plain" session: the secret travels over the
        /// local, per-user session bus only, as with `secret-tool` and libsecret's default.
        pub fn open() -> zbus::Result<Keyring> {
            let conn = Connection::session()?;
            let reply = conn.call_method(Some(BUS), SERVICE_PATH, Some(SERVICE), "OpenSession", &("plain", Value::from("")))?;
            let (_, session): (OwnedValue, OwnedObjectPath) = reply.body().deserialize()?;
            Ok(Keyring { conn, session })
        }

        fn call<B>(&self, path: &str, iface: &str, method: &str, body: &B) -> zbus::Result<zbus::Message>
        where
            B: serde::Serialize + zbus::zvariant::DynamicType,
        {
            self.conn.call_method(Some(BUS), path, Some(iface), method, body)
        }

        /// Runs a prompt (e.g. "unlock your keyring") and waits for it; `false` if dismissed.
        fn prompt(&self, path: OwnedObjectPath) -> zbus::Result<bool> {
            if no_prompt(&path) {
                return Ok(true);
            }
            let proxy = Proxy::new(&self.conn, BUS, path.as_str(), PROMPT)?;
            let mut completed = proxy.receive_signal("Completed")?;
            proxy.call_method("Prompt", &("",))?;
            let msg = completed.next().ok_or_else(|| zbus::Error::Failure("keyring prompt went away".into()))?;
            let (dismissed, _): (bool, OwnedValue) = msg.body().deserialize()?;
            Ok(!dismissed)
        }

        fn unlock(&self, paths: Vec<OwnedObjectPath>) -> zbus::Result<bool> {
            let reply = self.call(SERVICE_PATH, SERVICE, "Unlock", &(paths,))?;
            let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = reply.body().deserialize()?;
            self.prompt(prompt)
        }

        fn items(&self) -> zbus::Result<Vec<OwnedObjectPath>> {
            let reply = self.call(SERVICE_PATH, SERVICE, "SearchItems", &(attributes(),))?;
            let (mut unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) = reply.body().deserialize()?;
            unlocked.extend(locked);
            Ok(unlocked)
        }

        /// Saves (or replaces) the item in the default collection; `false` if there is none or
        /// the user declined to unlock it.
        pub fn store(&self, label: &str, secret: &[u8]) -> zbus::Result<bool> {
            let reply = self.call(SERVICE_PATH, SERVICE, "ReadAlias", &("default",))?;
            let collection: OwnedObjectPath = reply.body().deserialize()?;
            if no_prompt(&collection) || !self.unlock(vec![collection.clone()])? {
                return Ok(false);
            }
            let properties: HashMap<&str, Value> = HashMap::from([
                ("org.freedesktop.Secret.Item.Label", Value::from(label)),
                ("org.freedesktop.Secret.Item.Attributes", Value::from(attributes())),
            ]);
            let secret: Secret = (self.session.clone(), Vec::new(), secret.to_vec(), "application/json".into());
            let reply = self.call(collection.as_str(), COLLECTION, "CreateItem", &(properties, secret, true))?;
            let (_, prompt): (OwnedObjectPath, OwnedObjectPath) = reply.body().deserialize()?;
            self.prompt(prompt)
        }

        pub fn lookup(&self) -> zbus::Result<Option<Vec<u8>>> {
            let Some(item) = self.items()?.into_iter().next() else {
                return Ok(None);
            };
            if !self.unlock(vec![item.clone()])? {
                return Ok(None);
            }
            let reply = self.call(item.as_str(), ITEM, "GetSecret", &(&self.session,))?;
            let (_, _, value, _): Secret = reply.body().deserialize()?;
            Ok(Some(value))
        }

        pub fn clear(&self) -> zbus::Result<()> {
            for item in self.items()? {
                let reply = self.call(item.as_str(), ITEM, "Delete", &())?;
                let prompt: OwnedObjectPath = reply.body().deserialize()?;
                self.prompt(prompt)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a running, unlocked desktop keyring, and replaces any saved sign-in:
    /// `cargo test -p pod-tone3000 -- --ignored keyring`.
    #[test]
    #[ignore]
    fn keyring_round_trips() {
        let sealed = protect(b"{\"test\":true}").expect("no keyring");
        assert_eq!(sealed, MARKER);
        assert_eq!(saved_without_unlocking(&sealed), Some(true));
        assert_eq!(unprotect(&sealed).as_deref(), Some(&b"{\"test\":true}"[..]));
        keyring::Keyring::open().unwrap().clear().unwrap();
        assert_eq!(unprotect(&sealed), None);
    }
}
