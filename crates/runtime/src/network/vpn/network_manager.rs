//! Linux system VPN using a volatile NetworkManager connection.
use super::{
    Duration, Login, NetworkSpec, Outcome, Status, login, oneshot, sleep, timeout, vault::Secret,
    watch,
};
use std::collections::HashMap;
use zbus::{
    Connection,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};
use zeroize::Zeroizing;
const ACTIVATE: &str = "VPN login succeeded but NetworkManager could not connect. Check permissions and the OpenConnect plugin.";
const LOST: &str = "VPN disconnected. Check NetworkManager.";
const NM: &str = "org.freedesktop.NetworkManager";
const MANAGER: &str = "/org/freedesktop/NetworkManager";
async fn activate(
    spec: &NetworkSpec,
    user: &str,
    session: &[u8],
) -> Result<(Connection, OwnedObjectPath), &'static str> {
    let secrets = login::secrets(session).ok_or(ACTIVATE)?;
    let id = uuid::Uuid::new_v4().to_string();
    let data = HashMap::from([
        ("gateway", spec.gateway.as_str()),
        ("protocol", spec.protocol.as_str()),
    ]);
    let settings = HashMap::from([
        (
            "connection",
            HashMap::from([
                ("id", Value::from(format!("rs-termix-{id}"))),
                ("uuid", Value::from(id)),
                ("type", Value::from("vpn")),
                ("autoconnect", Value::from(false)),
                ("permissions", Value::from(vec![format!("user:{user}:")])),
            ]),
        ),
        (
            "vpn",
            HashMap::from([
                (
                    "service-type",
                    Value::from("org.freedesktop.NetworkManager.openconnect"),
                ),
                ("data", Value::from(data)),
                ("secrets", Value::from(secrets)),
            ]),
        ),
    ]);
    // A dedicated bus connection binds this volatile VPN's lifetime to this
    // job even if we exit during activation or before receiving its path.
    let options = HashMap::from([
        ("persist", Value::from("volatile")),
        ("bind-activation", Value::from("dbus-client")),
    ]);
    let bus = Connection::system().await.map_err(|_| ACTIVATE)?;
    let any = ObjectPath::from_static_str_unchecked("/");
    let reply = bus
        .call_method(
            Some(NM),
            MANAGER,
            Some(NM),
            "AddAndActivateConnection2",
            &(settings, &any, &any, options),
        )
        .await
        .map_err(|_| ACTIVATE)?;
    let (_, active, _): (
        OwnedObjectPath,
        OwnedObjectPath,
        HashMap<String, OwnedValue>,
    ) = reply.body().deserialize().map_err(|_| ACTIVATE)?;
    Ok((bus, active))
}

async fn monitor(
    bus: &Connection,
    path: &OwnedObjectPath,
    status: &watch::Sender<Status>,
    login: Login,
    saved: Secret,
) -> Outcome {
    let mut pending = Some((login, saved));
    let started = tokio::time::Instant::now();
    loop {
        let state = async {
            let reply = bus
                .call_method(
                    Some(NM),
                    path.as_str(),
                    Some("org.freedesktop.DBus.Properties"),
                    "Get",
                    &("org.freedesktop.NetworkManager.Connection.Active", "State"),
                )
                .await
                .ok()?;
            u32::try_from(reply.body().deserialize::<OwnedValue>().ok()?).ok()
        };
        match timeout(Duration::from_secs(6), state).await.ok().flatten() {
            Some(1) if pending.is_some() && started.elapsed() < Duration::from_secs(90) => {}
            Some(2) => {
                if let Some((login, saved)) = pending.take() {
                    login::activated(status, login, saved).await;
                }
            }
            _ => return Err(if pending.is_none() { LOST } else { ACTIVATE }),
        }
        sleep(Duration::from_secs(if pending.is_none() { 4 } else { 1 })).await;
    }
}

pub(super) async fn connect(
    login: Login,
    saved: Secret,
    session: Zeroizing<Vec<u8>>,
    status: &watch::Sender<Status>,
    mut cancel: oneshot::Receiver<()>,
) -> Outcome {
    let start = async {
        let user = super::local_user().await?;
        timeout(
            Duration::from_secs(60),
            activate(&login.profile.spec, &user, &session),
        )
        .await
        .map_err(|_| ACTIVATE)?
    };
    let (bus, active) = tokio::select! {
        biased;
        _ = &mut cancel => return Ok(()),
        result = start => result?,
    };
    drop(session);
    let result = tokio::select! {
        _ = cancel => Ok(()),
        outcome = monitor(&bus,&active,status,login,saved) => outcome,
    };
    let stop = bus.call_method(Some(NM), MANAGER, Some(NM), "DeactivateConnection", &active);
    let stopped = matches!(timeout(Duration::from_secs(8), stop).await, Ok(Ok(_)));
    if result.is_ok() && !stopped {
        return Err(super::CLEANUP);
    }
    result
}
