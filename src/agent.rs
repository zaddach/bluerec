use anyhow::{Context, Result};
use dbus::arg::{PropMap, RefArg};
use dbus::nonblock::SyncConnection;
use dbus::Path;
use dbus_crossroads::{Crossroads, IfaceBuilder};
use log::{error, info, warn};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const AGENT_PATH: &str = "/org/bluez/bluerec/agent";
const AGENT_CAPABILITY: &str = "NoInputNoOutput";

/// Bluetooth Agent for handling pairing requests
pub struct BluetoothAgent {
    conn: Arc<SyncConnection>,
    crossroads: Arc<Mutex<Crossroads>>,
}

impl BluetoothAgent {
    /// Create a new Bluetooth agent
    pub fn new(conn: Arc<SyncConnection>) -> Result<Self> {
        let mut cr = Crossroads::new();
        
        // Register the Agent1 interface
        let iface_token = cr.register("org.bluez.Agent1", |b: &mut IfaceBuilder<()>| {
            // Release method - called when agent is unregistered
            b.method("Release", (), (), move |_, _, (): ()| {
                info!("Bluetooth agent released");
                Ok(())
            });
            
            // RequestPinCode - return a PIN code (not used for NoInputNoOutput)
            b.method(
                "RequestPinCode",
                ("device",),
                ("pincode",),
                move |_, _, (device,): (Path,)| {
                    info!("PIN code requested for device: {}", device);
                    // For NoInputNoOutput capability, this shouldn't be called
                    Err::<(String,), _>(dbus::MethodErr::failed(&"PIN not supported"))
                },
            );
            
            // RequestPasskey - return a passkey (not used for NoInputNoOutput)
            b.method(
                "RequestPasskey",
                ("device",),
                ("passkey",),
                move |_, _, (device,): (Path,)| {
                    info!("Passkey requested for device: {}", device);
                    // For NoInputNoOutput capability, this shouldn't be called
                    Err::<(u32,), _>(dbus::MethodErr::failed(&"Passkey not supported"))
                },
            );
            
            // DisplayPinCode - display a PIN code (not used for NoInputNoOutput)
            b.method(
                "DisplayPinCode",
                ("device", "pincode"),
                (),
                move |_, _, (device, pincode): (Path, String)| {
                    info!("Display PIN code {} for device: {}", pincode, device);
                    Ok(())
                },
            );
            
            // DisplayPasskey - display a passkey (not used for NoInputNoOutput)
            b.method(
                "DisplayPasskey",
                ("device", "passkey", "entered"),
                (),
                move |_, _, (device, passkey, entered): (Path, u32, u16)| {
                    info!("Display passkey {} (entered: {}) for device: {}", passkey, entered, device);
                    Ok(())
                },
            );
            
            // RequestConfirmation - confirm a passkey (not used for NoInputNoOutput)
            b.method(
                "RequestConfirmation",
                ("device", "passkey"),
                (),
                move |_, _, (device, passkey): (Path, u32)| {
                    info!("Confirm passkey {} for device: {}", passkey, device);
                    // Auto-confirm for NoInputNoOutput
                    Ok(())
                },
            );
            
            // RequestAuthorization - authorize a service request
            b.method(
                "RequestAuthorization",
                ("device",),
                (),
                move |_, _, (device,): (Path,)| {
                    info!("Authorization requested for device: {}", device);
                    // Auto-authorize
                    Ok(())
                },
            );
            
            // AuthorizeService - authorize a specific service
            b.method(
                "AuthorizeService",
                ("device", "uuid"),
                (),
                move |_, _, (device, uuid): (Path, String)| {
                    info!("Service authorization requested for {} on device: {}", uuid, device);
                    // Auto-authorize all services
                    Ok(())
                },
            );
            
            // Cancel - cancel any ongoing pairing request
            b.method("Cancel", (), (), move |_, _, (): ()| {
                info!("Pairing request cancelled");
                Ok(())
            });
        });
        
        // Insert the agent object
        cr.insert(AGENT_PATH, &[iface_token], ());
        
        Ok(Self {
            conn,
            crossroads: Arc::new(Mutex::new(cr)),
        })
    }
    
    /// Register the agent with BlueZ AgentManager
    pub async fn register(&self) -> Result<()> {
        info!("Registering Bluetooth agent at {}", AGENT_PATH);
        
        let proxy = dbus::nonblock::Proxy::new(
            "org.bluez",
            "/org/bluez",
            Duration::from_secs(5),
            self.conn.clone(),
        );
        
        // Call RegisterAgent method
        info!("Calling RegisterAgent on org.bluez.AgentManager1...");
        match proxy
            .method_call(
                "org.bluez.AgentManager1",
                "RegisterAgent",
                (Path::from(AGENT_PATH), AGENT_CAPABILITY),
            )
            .await
        {
            Ok(()) => {
                info!("Bluetooth agent registered successfully with capability: {}", AGENT_CAPABILITY);
            }
            Err(e) => {
                error!("Failed to register agent: {}", e);
                return Err(anyhow::anyhow!("Agent registration failed: {}", e));
            }
        }
        
        // Request to make this the default agent
        info!("Setting as default agent...");
        match proxy
            .method_call(
                "org.bluez.AgentManager1",
                "RequestDefaultAgent",
                (Path::from(AGENT_PATH),),
            )
            .await
        {
            Ok(()) => {
                info!("Bluetooth agent set as default");
                Ok(())
            }
            Err(e) => {
                error!("Failed to set default agent: {}", e);
                Err(anyhow::anyhow!("Failed to set default agent: {}", e))
            }
        }
    }
    
    /// Unregister the agent from BlueZ
    pub async fn unregister(&self) -> Result<()> {
        info!("Unregistering Bluetooth agent");
        
        let proxy = dbus::nonblock::Proxy::new(
            "org.bluez",
            "/org/bluez",
            Duration::from_secs(5),
            self.conn.clone(),
        );
        
        let _: () = proxy
            .method_call(
                "org.bluez.AgentManager1",
                "UnregisterAgent",
                (Path::from(AGENT_PATH),),
            )
            .await
            .context("Failed to unregister Bluetooth agent")?;
        
        info!("Bluetooth agent unregistered");
        Ok(())
    }
    
    /// Get the crossroads instance for message handling
    pub fn get_crossroads(&self) -> Arc<Mutex<Crossroads>> {
        self.crossroads.clone()
    }
}
