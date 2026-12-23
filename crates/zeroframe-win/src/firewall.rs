//! Windows Firewall rules through the `NetSecurity` PowerShell cmdlets, always in the local
//! persistent store (`-PolicyStore PersistentStore`) and always by name.
//! Faithful Rust port of `Zeroframe.Core/Platform/Windows/WindowsFirewallRules.cs`.

use crate::powershell;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Mutex;
use zeroframe_core::platform::{FirewallRule, FirewallRules, PlatformError, PlatformResult};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    name: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    service: String,
    #[serde(default)]
    direction: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    enabled: String,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    other: bool,
}

/// Firewall rules in the local persistent store with per-instance read caching.
#[derive(Default)]
pub struct WindowsFirewallRules {
    cache: Mutex<HashMap<String, Option<FirewallRule>>>,
}

impl WindowsFirewallRules {
    pub fn new() -> Self {
        Self::default()
    }

    fn clear_cache(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.clear();
        }
    }
}

impl FirewallRules for WindowsFirewallRules {
    fn get(&self, name: &str) -> PlatformResult<Option<FirewallRule>> {
        let key = name.to_lowercase();
        {
            let guard = self
                .cache
                .lock()
                .map_err(|_| PlatformError::other("FirewallRules cache lock poisoned."))?;
            if let Some(cached) = guard.get(&key) {
                return Ok(cached.clone());
            }
        }

        let rule = read_rule(name)?;
        if let Ok(mut guard) = self.cache.lock() {
            guard.insert(key, rule.clone());
        }
        Ok(rule)
    }

    fn create(&self, rule: &FirewallRule) -> PlatformResult<()> {
        if rule.other_conditions {
            return Err(PlatformError::other(format!(
                "Firewall rule {} had conditions Zeroframe can't make again.",
                rule.name
            )));
        }
        let script = build_create_script(rule);
        let result = powershell::run_ok(&script, None);
        self.clear_cache();
        result
    }

    fn remove(&self, name: &str) -> PlatformResult<()> {
        let script = format!(
            "Remove-NetFirewallRule -Name {} -PolicyStore PersistentStore",
            powershell::quote(name)
        );
        let result = powershell::run_ok(&script, None);
        self.clear_cache();
        result
    }
}

fn read_rule(name: &str) -> PlatformResult<Option<FirewallRule>> {
    let quoted = powershell::quote(name);
    let script = format!(
        "$r = Get-NetFirewallRule -Name {quoted} -PolicyStore PersistentStore -ErrorAction SilentlyContinue | Select-Object -First 1\n\
         if ($r) {{\n\
           $s = $r | Get-NetFirewallServiceFilter\n\
           $a = $r | Get-NetFirewallAddressFilter\n\
           $p = $r | Get-NetFirewallPortFilter\n\
           $x = $r | Get-NetFirewallApplicationFilter\n\
           $i = $r | Get-NetFirewallInterfaceFilter\n\
           $t = $r | Get-NetFirewallInterfaceTypeFilter\n\
           $c = $r | Get-NetFirewallSecurityFilter\n\
           $any = @($a.LocalAddress) + @($a.RemoteAddress) + @($p.Protocol) + @($p.LocalPort) + @($p.RemotePort) + @($p.IcmpType) +\n\
             @([string]$p.DynamicTarget) + @($x.Program) + @($i.InterfaceAlias) + @([string]$t.InterfaceType) +\n\
             @($c.LocalUser) + @($c.RemoteUser) + @($c.RemoteMachine)\n\
           $other = [bool]@($any | Where-Object {{ [string]$_ -ne 'Any' }}).Count -or [bool]$x.Package -or [bool]$r.Owner -or\n\
             [string]$c.Authentication -ne 'NotRequired' -or [string]$c.Encryption -ne 'NotRequired' -or $c.OverrideBlockRules -or\n\
             $r.LooseSourceMapping -or $r.LocalOnlyMapping -or [string]$r.EdgeTraversalPolicy -ne 'Block'\n\
           ConvertTo-Json -Compress -InputObject @{{ name = $r.Name; displayName = $r.DisplayName; service = [string]$s.Service;\n\
             direction = [string]$r.Direction; action = [string]$r.Action; enabled = [string]$r.Enabled;\n\
             profile = [string]$r.Profile; description = [string]$r.Description; other = [bool]$other }}\n\
         }} else {{ 'null' }}"
    );

    let row: Option<Row> = powershell::run_json(&script, None)?;
    Ok(row.map(|r| FirewallRule {
        name: r.name,
        display_name: r.display_name,
        service: r.service,
        outbound: r.direction.eq_ignore_ascii_case("Outbound"),
        block: r.action.eq_ignore_ascii_case("Block"),
        enabled: r.enabled.eq_ignore_ascii_case("True"),
        profile: r.profile,
        description: r.description,
        other_conditions: r.other,
    }))
}

fn build_create_script(rule: &FirewallRule) -> String {
    let profiles = rule
        .profile
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(powershell::quote)
        .collect::<Vec<_>>()
        .join(",");
    let description_arg = if rule.description.is_empty() {
        String::new()
    } else {
        format!("-Description {} ", powershell::quote(&rule.description))
    };
    format!(
        "New-NetFirewallRule -Name {} -DisplayName {} {}-Service {} -Direction {} -Action {} -Enabled {} -Profile {} -PolicyStore PersistentStore | Out-Null",
        powershell::quote(&rule.name),
        powershell::quote(&rule.display_name),
        description_arg,
        powershell::quote(&rule.service),
        if rule.outbound { "Outbound" } else { "Inbound" },
        if rule.block { "Block" } else { "Allow" },
        if rule.enabled { "True" } else { "False" },
        profiles,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_create_script_formats_profiles_and_flags() {
        let rule = FirewallRule {
            name: "Zeroframe-Test".to_string(),
            display_name: "Zeroframe Test".to_string(),
            service: "DiagTrack".to_string(),
            outbound: true,
            block: true,
            enabled: true,
            profile: "Domain, Private".to_string(),
            description: FirewallRule::ZEROFRAME_DESCRIPTION.to_string(),
            other_conditions: false,
        };
        let script = build_create_script(&rule);
        assert!(script.contains("-Name 'Zeroframe-Test'"));
        assert!(script.contains("-Description 'Added by Zeroframe.'"));
        assert!(script.contains("-Direction Outbound -Action Block -Enabled True"));
        assert!(script.contains("-Profile 'Domain','Private' -PolicyStore PersistentStore"));
    }

    #[test]
    fn create_refuses_rules_with_other_conditions() {
        let fw = WindowsFirewallRules::new();
        let rule = FirewallRule {
            name: "Zeroframe-Other".to_string(),
            display_name: "Other".to_string(),
            service: "Any".to_string(),
            outbound: true,
            block: true,
            enabled: true,
            profile: "Any".to_string(),
            description: String::new(),
            other_conditions: true,
        };
        let err = fw.create(&rule).unwrap_err();
        assert!(
            err.to_string()
                .contains("had conditions Zeroframe can't make again")
        );
    }
}
