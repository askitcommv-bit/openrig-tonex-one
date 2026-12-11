//! Linux (and other Unix) crypto for sign-in: `/dev/urandom` and a small SHA-256 for PKCE, and
//! the desktop keyring (freedesktop Secret Service over D-Bus: GNOME Keyring, KWallet, KeePassXC)
//! in place of DPAPI. Like macOS, `protect` puts the sign-in in the keyring and returns a short
//! marker for the token file; `unprotect` reads the item back when it sees that marker. With no
//! keyring, `protect` returns `None`: the sign-in is then kept for this session only, never
//! written to disk in the clear. Each app's item is its own: the `service` attribute and the
//! label come from its [`Vault`].

use super::Vault;
use std::io::Read;

/// What the token file holds: the secret itself is in the keyring.
const MARKER: &[u8] = b"openrig-secret-service:v1";

/// The secret lives in the keyring; the token file only holds [`MARKER`].
pub const KEEPS_SECRET_OUTSIDE_FILE: bool = true;

pub fn random(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut v))
        .expect("reading /dev/urandom failed");
    v
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    super::sha256_soft::sha256(data)
}

/// Stores the sign-in in the keyring; returns what the token file should hold.
pub fn protect(vault: &Vault, data: &[u8]) -> Option<Vec<u8>> {
    let keyring = keyring::Keyring::open(vault.service()).ok()?;
    keyring.store(vault.label(), data).ok()?.then(|| MARKER.to_vec())
}

pub fn unprotect(vault: &Vault, data: &[u8]) -> Option<Vec<u8>> {
    if data != MARKER {
        return None;
    }
    keyring::Keyring::open(vault.service()).ok()?.lookup().ok()?
}

/// Removes the keyring item (on sign-out). Blocking, and the keyring may ask the user to unlock
/// it first: `Vault::forget` runs it on its own thread.
pub fn delete(vault: &Vault) {
    if let Ok(keyring) = keyring::Keyring::open(vault.service()) {
        let _ = keyring.clear();
    }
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


    fn no_prompt(path: &OwnedObjectPath) -> bool {
        path.as_str() == "/"
    }

    pub struct Keyring {
        conn: Connection,
        session: OwnedObjectPath,
        /// The item's `service` attribute (the vault's service).
        service: String,
    }

    impl Keyring {
        /// Connects to the session bus and opens a "plain" session: the secret travels over the
        /// local, per-user session bus only, as with `secret-tool` and libsecret's default.
        pub fn open(service: &str) -> zbus::Result<Keyring> {
            let conn = Connection::session()?;
            let reply = conn.call_method(Some(BUS), SERVICE_PATH, Some(SERVICE), "OpenSession", &("plain", Value::from("")))?;
            let (_, session): (OwnedValue, OwnedObjectPath) = reply.body().deserialize()?;
            Ok(Keyring { conn, session, service: service.to_string() })
        }

        fn attributes(&self) -> HashMap<&str, &str> {
            HashMap::from([("service", self.service.as_str()), ("account", "sign-in")])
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
            let reply = self.call(SERVICE_PATH, SERVICE, "SearchItems", &(self.attributes(),))?;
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
                ("org.freedesktop.Secret.Item.Attributes", Value::from(self.attributes())),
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

    /// Needs a running, unlocked desktop keyring (uses its own test item, not a real sign-in):
    /// `cargo test -p pod-tone3000 -- --ignored keyring`.
    #[test]
    #[ignore]
    fn keyring_round_trips() {
        let vault = Vault::for_app(&crate::AppInfo::new("pod-tone3000 test", "t/1", "test.pod-tone3000"));
        let sealed = protect(&vault, b"{\"test\":true}").expect("no keyring");
        assert_eq!(sealed, MARKER);
        assert_eq!(saved_without_unlocking(&sealed), Some(true));
        assert_eq!(unprotect(&vault, &sealed).as_deref(), Some(&b"{\"test\":true}"[..]));
        delete(&vault);
        assert_eq!(unprotect(&vault, &sealed), None);
    }
}
