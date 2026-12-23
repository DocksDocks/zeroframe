//! Local QoS policies through the `NetQos` PowerShell cmdlets (default policy store, persists
//! across reboots).
//! Faithful Rust port of `WindowsQosPolicies` in `Zeroframe.Core/Platform/Windows/WindowsUserSettings.cs`.

use crate::powershell;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Mutex;
use zeroframe_core::model::QosProtocol;
use zeroframe_core::platform::{PlatformError, PlatformResult, QosPolicies, QosPolicy};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    name: String,
    #[serde(default)]
    app_path: String,
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    dscp: i32,
}

/// Local QoS policies with per-instance read caching.
#[derive(Default)]
pub struct WindowsQosPolicies {
    cache: Mutex<HashMap<String, Option<QosPolicy>>>,
}

impl WindowsQosPolicies {
    pub fn new() -> Self {
        Self::default()
    }

    fn clear_cache(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.clear();
        }
    }
}

impl QosPolicies for WindowsQosPolicies {
    fn get(&self, name: &str) -> PlatformResult<Option<QosPolicy>> {
        let key = name.to_lowercase();
        {
            let guard = self
                .cache
                .lock()
                .map_err(|_| PlatformError::other("QosPolicies cache lock poisoned."))?;
            if let Some(cached) = guard.get(&key) {
                return Ok(cached.clone());
            }
        }

        let policy = read_policy(name)?;
        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(key, policy.clone());
        }
        Ok(policy)
    }

    fn create(&self, policy: &QosPolicy) -> PlatformResult<()> {
        let script = build_create_script(policy);
        let result = powershell::run_ok(&script, None);
        self.clear_cache();
        result
    }

    fn remove(&self, name: &str) -> PlatformResult<()> {
        let script = format!(
            "Remove-NetQosPolicy -Name {} -Confirm:$false",
            powershell::quote(name)
        );
        let result = powershell::run_ok(&script, None);
        self.clear_cache();
        result
    }
}

fn read_policy(name: &str) -> PlatformResult<Option<QosPolicy>> {
    let quoted = powershell::quote(name);
    let script = format!(
        "$p = Get-NetQosPolicy -Name {quoted} -ErrorAction SilentlyContinue | Select-Object -First 1\n\
         if ($p) {{\n\
           ConvertTo-Json -Compress -InputObject @{{ name = $p.Name; appPath = [string]$p.AppPathNameMatchCondition;\n\
             protocol = [string]$p.IPProtocolMatchCondition; dscp = [int]$p.DSCPAction }}\n\
         }} else {{ 'null' }}"
    );
    let row: Option<Row> = powershell::run_json(&script, None)?;
    Ok(row.map(|r| QosPolicy {
        name: r.name,
        app_path: r.app_path,
        protocol: parse_protocol(&r.protocol),
        dscp: r.dscp.max(0) as u32,
    }))
}

fn build_create_script(policy: &QosPolicy) -> String {
    let proto = match policy.protocol {
        QosProtocol::Tcp => "TCP",
        QosProtocol::Udp => "UDP",
        QosProtocol::Both => "BOTH",
    };
    format!(
        "New-NetQosPolicy -Name {} -AppPathNameMatchCondition {} -IPProtocolMatchCondition {} -DSCPAction {} -NetworkProfile All | Out-Null",
        powershell::quote(&policy.name),
        powershell::quote(&policy.app_path),
        proto,
        policy.dscp,
    )
}

// The cmdlet reports the protocol as a name or, depending on formatting, as its CIM number.
fn parse_protocol(value: &str) -> QosProtocol {
    match value.trim().to_ascii_uppercase().as_str() {
        "TCP" | "1" => QosProtocol::Tcp,
        "UDP" | "2" => QosProtocol::Udp,
        _ => QosProtocol::Both,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_protocol_handles_names_and_cim_numbers() {
        assert_eq!(parse_protocol("TCP"), QosProtocol::Tcp);
        assert_eq!(parse_protocol("1"), QosProtocol::Tcp);
        assert_eq!(parse_protocol("udp"), QosProtocol::Udp);
        assert_eq!(parse_protocol("2"), QosProtocol::Udp);
        assert_eq!(parse_protocol("Both"), QosProtocol::Both);
        assert_eq!(parse_protocol("3"), QosProtocol::Both);
    }

    #[test]
    fn build_create_script_sets_network_profile_all() {
        let policy = QosPolicy {
            name: "Zeroframe VALORANT".to_string(),
            app_path: "VALORANT-Win64-Shipping.exe".to_string(),
            protocol: QosProtocol::Udp,
            dscp: 46,
        };
        let script = build_create_script(&policy);
        assert!(script.contains("-Name 'Zeroframe VALORANT'"));
        assert!(script.contains("-IPProtocolMatchCondition UDP"));
        assert!(script.contains("-DSCPAction 46 -NetworkProfile All"));
    }
}
