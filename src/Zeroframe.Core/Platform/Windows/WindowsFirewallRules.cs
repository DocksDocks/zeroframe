using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>
/// Firewall rules through the NetSecurity cmdlets, always in the local persistent store and always by name. The cmdlets
/// read wildcards in a name, which Guardrails keep out of the names Zeroframe passes.
/// </summary>
public sealed class WindowsFirewallRules : IFirewallRules
{
    private sealed record Row(string Name, string DisplayName, string Service, string Direction, string Action, string Enabled,
        string Profile, string Description, bool Other);

    private readonly Dictionary<string, FirewallRule?> _cache = new(StringComparer.OrdinalIgnoreCase);

    public FirewallRule? Get(string name)
    {
        if (_cache.TryGetValue(name, out var cached))
            return cached;
        var rule = Read(name);
        _cache[name] = rule;
        return rule;
    }

    private static FirewallRule? Read(string name)
    {
        // Direction, action, enabled and profile are enums the cmdlets print by name; a rule without a service filter reads
        // "Any". The other conditions live in filters of their own (Get-NetFirewallRule's description), each "Any", empty or
        // off unless set: New-NetFirewallRule's defaults, and Block for edge traversal.
        var json = PowerShellRunner.Run($$"""
            $r = Get-NetFirewallRule -Name {{PowerShellRunner.Quote(name)}} -PolicyStore PersistentStore -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($r) {
              $s = $r | Get-NetFirewallServiceFilter
              $a = $r | Get-NetFirewallAddressFilter
              $p = $r | Get-NetFirewallPortFilter
              $x = $r | Get-NetFirewallApplicationFilter
              $i = $r | Get-NetFirewallInterfaceFilter
              $t = $r | Get-NetFirewallInterfaceTypeFilter
              $c = $r | Get-NetFirewallSecurityFilter
              $any = @($a.LocalAddress) + @($a.RemoteAddress) + @($p.Protocol) + @($p.LocalPort) + @($p.RemotePort) + @($p.IcmpType) +
                @([string]$p.DynamicTarget) + @($x.Program) + @($i.InterfaceAlias) + @([string]$t.InterfaceType) +
                @($c.LocalUser) + @($c.RemoteUser) + @($c.RemoteMachine)
              $other = [bool]@($any | Where-Object { [string]$_ -ne 'Any' }).Count -or [bool]$x.Package -or [bool]$r.Owner -or
                [string]$c.Authentication -ne 'NotRequired' -or [string]$c.Encryption -ne 'NotRequired' -or $c.OverrideBlockRules -or
                $r.LooseSourceMapping -or $r.LocalOnlyMapping -or [string]$r.EdgeTraversalPolicy -ne 'Block'
              ConvertTo-Json -Compress -InputObject @{ name = $r.Name; displayName = $r.DisplayName; service = [string]$s.Service;
                direction = [string]$r.Direction; action = [string]$r.Action; enabled = [string]$r.Enabled;
                profile = [string]$r.Profile; description = [string]$r.Description; other = [bool]$other }
            } else { 'null' }
            """).Trim();
        var row = System.Text.Json.JsonSerializer.Deserialize<Row?>(json, ZeroframeJson.Options);
        return row is null ? null : new FirewallRule(row.Name, row.DisplayName, row.Service,
            Outbound: row.Direction.Equals("Outbound", StringComparison.OrdinalIgnoreCase),
            Block: row.Action.Equals("Block", StringComparison.OrdinalIgnoreCase),
            Enabled: row.Enabled.Equals("True", StringComparison.OrdinalIgnoreCase),
            row.Profile, row.Description, row.Other);
    }

    // -Enabled takes the strings True and False, not PowerShell booleans. -Profile takes several profiles separated by
    // commas, which PowerShell reads as a list; a rule can have no description.
    public void Create(FirewallRule rule)
    {
        if (rule.OtherConditions)
            throw new InvalidOperationException($"Firewall rule {rule.Name} had conditions Zeroframe can't make again.");
        var profiles = string.Join(",", rule.Profile.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .Select(PowerShellRunner.Quote));
        try
        {
            PowerShellRunner.Run(
                $"New-NetFirewallRule -Name {PowerShellRunner.Quote(rule.Name)} -DisplayName {PowerShellRunner.Quote(rule.DisplayName)} " +
                (rule.Description.Length > 0 ? $"-Description {PowerShellRunner.Quote(rule.Description)} " : "") +
                $"-Service {PowerShellRunner.Quote(rule.Service)} " +
                $"-Direction {(rule.Outbound ? "Outbound" : "Inbound")} -Action {(rule.Block ? "Block" : "Allow")} " +
                $"-Enabled {(rule.Enabled ? "True" : "False")} -Profile {profiles} -PolicyStore PersistentStore | Out-Null");
        }
        finally
        {
            _cache.Clear();
        }
    }

    public void Remove(string name)
    {
        try
        {
            PowerShellRunner.Run($"Remove-NetFirewallRule -Name {PowerShellRunner.Quote(name)} -PolicyStore PersistentStore");
        }
        finally
        {
            _cache.Clear();
        }
    }
}
