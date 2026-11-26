mod backends;

use std::collections::HashMap;

use tokio::sync::Mutex;
use vpn_common::{BUS_NAME, OBJECT_PATH};
use zbus::{
    connection::Builder, fdo, message::Header, zvariant::Value, Connection, Proxy, SignalContext,
};

const ACTION: &str = "io.github.gnomewireguard.manage-connections";
type AuthorizationResult = (bool, bool, HashMap<String, String>);

struct Manager {
    changes: Mutex<()>,
}

impl Manager {
    async fn authorize(connection: &Connection, header: &Header<'_>) -> fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::AccessDenied("Missing caller".into()))?;
        let subject = (
            "system-bus-name",
            HashMap::from([("name", Value::from(sender.as_str()))]),
        );
        let proxy = Proxy::new(
            connection,
            "org.freedesktop.PolicyKit1",
            "/org/freedesktop/PolicyKit1/Authority",
            "org.freedesktop.PolicyKit1.Authority",
        )
        .await
        .map_err(fdo::Error::ZBus)?;
        let ((authorized, _, _),): (AuthorizationResult,) = proxy
            .call(
                "CheckAuthorization",
                &(subject, ACTION, HashMap::<&str, &str>::new(), 1_u32, ""),
            )
            .await
            .map_err(fdo::Error::ZBus)?;
        if authorized {
            Ok(())
        } else {
            Err(fdo::Error::AccessDenied("Authorization required".into()))
        }
    }

    async fn change(
        &self,
        id: &str,
        active: bool,
        connection: &Connection,
        header: &Header<'_>,
        signal: &SignalContext<'_>,
    ) -> fdo::Result<()> {
        Self::authorize(connection, header).await?;
        let _guard = self.changes.lock().await;
        backends::set_active(id, active).await?;
        if let Err(error) = Self::connection_changed(signal).await {
            eprintln!("Could not emit ConnectionChanged: {error}");
        }
        Ok(())
    }
}

#[zbus::interface(name = "io.github.gnomewireguard.Manager")]
impl Manager {
    async fn get_connections(&self) -> fdo::Result<String> {
        let connections = backends::list().await?;
        serde_json::to_string(&connections).map_err(|error| fdo::Error::Failed(error.to_string()))
    }

    async fn connect(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_context)] signal: SignalContext<'_>,
    ) -> fdo::Result<()> {
        self.change(id, true, connection, &header, &signal).await
    }

    async fn disconnect(
        &self,
        id: &str,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_context)] signal: SignalContext<'_>,
    ) -> fdo::Result<()> {
        self.change(id, false, connection, &header, &signal).await
    }

    #[zbus(signal)]
    async fn connection_changed(signal: &SignalContext<'_>) -> zbus::Result<()>;
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> zbus::Result<()> {
    let _connection = Builder::system()?
        .serve_at(
            OBJECT_PATH,
            Manager {
                changes: Mutex::new(()),
            },
        )?
        .name(BUS_NAME)?
        .build()
        .await?;
    std::future::pending::<()>().await;
    Ok(())
}
