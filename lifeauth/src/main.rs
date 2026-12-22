// SPDX-License-Identifier: GPL-3.0-or-later
// lifeauth — the session's credentials agent for LifeBranch, three in one:
//
//   polkit          admin rights (mounting a disk, `pkexec`, a settings change):
//                   asks your password and hands it to polkit's helper, which
//                   runs PAM as root. Replaces polkit-kde-agent.
//   Bluetooth       pairing that needs a PIN, a passkey or "do the codes
//                   match?". Replaces blueman-applet's agent.
//   NetworkManager  a secret a connection lacks: a new wifi's password, an
//                   enterprise network's login, a VPN's password. Replaces
//                   nm-applet's agent.
//
// Every question is a lifemenu prompt, in the desktop's own look. Run one per
// graphical session (niri spawns it). The polkit part is required; the other
// two register whenever bluetoothd / NetworkManager are there.

mod agent;
mod bluetooth;
mod helper;
mod prompt;
mod secrets;

use futures_core::Stream;
use std::collections::HashMap;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

const PATH: &str = "/org/lifebranch/AuthenticationAgent";

/// The logind session to register for. Processes niri spawns may live in a
/// user service rather than the session scope, so fall back to the session
/// logind calls the user's display (what libpolkit itself does).
async fn session_id(bus: &Connection) -> Result<String, String> {
    if let Some(id) = std::env::var("XDG_SESSION_ID").ok().filter(|s| !s.is_empty()) {
        return Ok(id);
    }
    // SAFETY: getuid cannot fail.
    let uid = unsafe { libc::getuid() };
    let reply = bus
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetUser",
            &(uid,),
        )
        .await
        .map_err(|e| format!("logind GetUser: {e}"))?;
    let user: OwnedObjectPath = reply.body().deserialize().map_err(|e| e.to_string())?;
    let reply = bus
        .call_method(
            Some("org.freedesktop.login1"),
            user.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.login1.User", "Display"),
        )
        .await
        .map_err(|e| format!("logind Display: {e}"))?;
    let v: OwnedVariant = reply.body().deserialize().map_err(|e| e.to_string())?;
    let (id, _): (String, OwnedObjectPath) = v.try_into().map_err(|e: zbus::Error| e.to_string())?;
    if id.is_empty() {
        return Err("logind reports no graphical session for this user".into());
    }
    Ok(id)
}

/// The next message of a stream (what futures-util's StreamExt::next does,
/// without the crate).
async fn next_message(s: &mut zbus::MessageStream) -> Option<zbus::Result<zbus::Message>> {
    std::future::poll_fn(|cx| std::pin::Pin::new(&mut *s).poll_next(cx)).await
}

/// Which agent to register.
#[derive(Clone, Copy)]
enum Service {
    Bluetooth,
    Secrets,
}

impl Service {
    fn bus_name(self) -> &'static str {
        match self {
            Service::Bluetooth => "org.bluez",
            Service::Secrets => "org.freedesktop.NetworkManager",
        }
    }

    fn what(self) -> &'static str {
        match self {
            Service::Bluetooth => "bluetooth",
            Service::Secrets => "network secrets",
        }
    }

    async fn register(self, bus: &Connection) -> zbus::Result<()> {
        match self {
            Service::Bluetooth => {
                let path = zbus::ObjectPath::try_from(bluetooth::PATH)?;
                bus.call_method(Some("org.bluez"), "/org/bluez", Some("org.bluez.AgentManager1"), "RegisterAgent", &(&path, "KeyboardDisplay"))
                    .await?;
                bus.call_method(Some("org.bluez"), "/org/bluez", Some("org.bluez.AgentManager1"), "RequestDefaultAgent", &(&path,)).await?;
            }
            Service::Secrets => {
                bus.call_method(
                    Some("org.freedesktop.NetworkManager"),
                    "/org/freedesktop/NetworkManager/AgentManager",
                    Some("org.freedesktop.NetworkManager.AgentManager"),
                    "RegisterWithCapabilities",
                    &("org.lifebranch.lifeauth", secrets::VPN_HINTS),
                )
                .await?;
            }
        }
        Ok(())
    }
}

/// Register with a service now, and again every time it (re)starts: both
/// bluetoothd and NetworkManager forget their agents when they restart.
/// Its own thread, in its own block_on, waiting on the service's name.
fn keep_registered(bus: &Connection, service: Service) {
    let bus = bus.clone();
    std::thread::spawn(move || {
        zbus::block_on(async move {
            let what = service.what();
            let try_now = async || match service.register(&bus).await {
                Ok(()) => eprintln!("lifeauth: {what} agent registered"),
                Err(e) => eprintln!("lifeauth: no {what} agent ({e})"),
            };
            try_now().await;
            let rule = format!("type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{}'", service.bus_name());
            let Ok(mut it) = zbus::MessageStream::for_match_rule(rule.as_str(), &bus, std::num::NonZeroUsize::new(8)).await else { return };
            while let Some(Ok(m)) = next_message(&mut it).await {
                if let Ok((_, _, new)) = m.body().deserialize::<(String, String, String)>() {
                    if !new.is_empty() {
                        // Give the service a moment to export its manager object.
                        // Blocking this thread is fine: its runtime serves
                        // nothing but this stream.
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        try_now().await;
                    }
                }
            }
        });
    });
}

async fn run() -> Result<(), String> {
    // The builder keeps the first error for build(): connecting and serving
    // all fail there.
    let bus = zbus::connection::Builder::system()
        .serve_at(PATH, agent::Agent::new())
        .serve_at(bluetooth::PATH, bluetooth::Agent::default())
        .serve_at(secrets::PATH, secrets::Agent::default())
        .build()
        .await
        .map_err(|e| format!("system bus: {e}"))?;
    keep_registered(&bus, Service::Bluetooth);
    keep_registered(&bus, Service::Secrets);

    let id = session_id(&bus).await?;
    let mut details: HashMap<&str, Variant> = HashMap::new();
    details.insert("session-id", Variant::from(id.as_str()));
    let subject = ("unix-session", details);
    let locale = std::env::var("LANG").unwrap_or_else(|_| "C".into());
    bus.call_method(
        Some("org.freedesktop.PolicyKit1"),
        "/org/freedesktop/PolicyKit1/Authority",
        Some("org.freedesktop.PolicyKit1.Authority"),
        "RegisterAuthenticationAgent",
        &(subject, locale.as_str(), PATH),
    )
    .await
    .map_err(|e| {
        let e = e.to_string();
        if e.contains("already exists") {
            format!("another authentication agent (polkit-kde-agent?) already serves session {id}")
        } else {
            format!("registering with polkit: {e}")
        }
    })?;
    eprintln!("lifeauth: agent for session {id}");

    // This thread stays in block_on, running the connection that serves the
    // agents, for as long as the process lives. polkitd forgets us when our
    // connection closes, so exiting (SIGTERM) needs no cleanup.
    std::future::pending().await
}

fn main() {
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!("lifeauth — polkit, Bluetooth pairing and NetworkManager secret agent (prompts through lifemenu)\nRun once per graphical session; takes no flags.");
        return;
    }
    if let Err(e) = zbus::block_on(run()) {
        eprintln!("lifeauth: {e}");
        std::process::exit(1);
    }
}
