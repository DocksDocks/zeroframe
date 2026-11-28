namespace Zeroframe.Core.Platform.Windows;

/// <summary>Advanced properties of physical adapters, matched by registry keyword (display names are localized).</summary>
public sealed class WindowsNetAdapters : INetAdapters
{
    private sealed record Row(string Adapter, string Keyword, string? Value, string[]? Valid, string? Default, string? Driver);

    private Row[]? _rows;

    public IReadOnlyList<NetAdapterProperty> Get(string keyword) =>
        Load().Where(r => r.Keyword.Equals(keyword, StringComparison.OrdinalIgnoreCase))
            // -join turns an unset value into "": report it as unset.
            .Select(r => new NetAdapterProperty(r.Adapter, r.Keyword, NullIfEmpty(r.Value), r.Valid ?? [], NullIfEmpty(r.Default), NullIfEmpty(r.Driver)))
            .ToList();

    public void Set(string adapter, string keyword, string value)
    {
        // Without -NoRestart the adapter restarts so the driver picks the value up (a few seconds offline).
        // -Name takes wildcards, so an adapter name with [ or * must be escaped to match only itself.
        PowerShellRunner.Run(
            $"Set-NetAdapterAdvancedProperty -Name ([WildcardPattern]::Escape({PowerShellRunner.Quote(adapter)})) " +
            $"-RegistryKeyword {PowerShellRunner.Quote(keyword)} -RegistryValue {PowerShellRunner.Quote(value)}");
        _rows = null;
    }

    public void Refresh() => _rows = null;

    private static string? NullIfEmpty(string? value) => string.IsNullOrEmpty(value) ? null : value;

    // A keyword's value is in the adapter's driver key (Microsoft's standardized INF keywords), which DEVPKEY_Device_Driver names.
    private Row[] Load() => _rows ??= PowerShellRunner.RunJson<Row[]>("""
        $rows = @(Get-NetAdapter -Physical | ForEach-Object {
          $name = $_.Name
          $driver = [string](Get-PnpDeviceProperty -InstanceId $_.PnPDeviceID -KeyName DEVPKEY_Device_Driver -ErrorAction SilentlyContinue).Data
          Get-NetAdapterAdvancedProperty -Name $name -AllProperties -ErrorAction SilentlyContinue | ForEach-Object {
            @{ adapter = $name; keyword = $_.RegistryKeyword; value = ($_.RegistryValue -join ',');
               valid = @(if ($_.ValidRegistryValues) { $_.ValidRegistryValues });
               default = ($_.DefaultRegistryValue -join ','); driver = $driver }
          }
        })
        ConvertTo-Json -Depth 4 -Compress -InputObject $rows
        """);
}
