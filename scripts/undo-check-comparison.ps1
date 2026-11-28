# Pure snapshot comparison, shared by the audit entry point and its synthetic fixtures.
$undoComparisonGuidPattern = '[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}'
$undoComparisonListed = '^(appx|provisioned|deprovisioned|power-plan|power):'

function Find-Owners($Owners, [string]$Key) {
    for ($k = $Key; $k; $k = $(if ($k.LastIndexOf('\') -gt 0) { $k.Substring(0, $k.LastIndexOf('\')) } else { '' })) {
        if ($Owners[$k]) { return $Owners[$k] -join ', ' }
    }
    # A Deprovisioned marker is named after the package family, which starts with the package name.
    if ($Key -match '^deprovisioned:([^_]+)_') {
        if ($Owners["deprovisioned:$($Matches[1])_"]) { return $Owners["deprovisioned:$($Matches[1])_"] -join ', ' }
    }
    ''
}

# Existing baseline files may contain the older service "start (can't read: ...)" wrapper.
function Test-Unreadable([string]$Value) {
    $Value.StartsWith("(can't read: ", [StringComparison]::Ordinal) -or
        $Value.StartsWith("start (can't read: ", [StringComparison]::Ordinal)
}

# Compare the observations, keeping unavailable reads separate from proven differences. An absent entry in a
# successfully enumerated list is meaningful; a missing targeted observation is not proof of absence.
function Compare-Snapshot($Old, $New, $Owners) {
    $plansOnlyOneSide = @($Old.Keys) + @($New.Keys) | Where-Object { $_ -like 'power-plan:*' } |
        Where-Object { -not ($Old.ContainsKey($_) -and $New.ContainsKey($_)) } | ForEach-Object { $_.Substring(11) }
    foreach ($key in (@($Old.Keys) + @($New.Keys) | Sort-Object -Unique)) {
        if ($key -match "^power:($undoComparisonGuidPattern)\\" -and $plansOnlyOneSide -contains $Matches[1]) { continue }
        $oldKnown = $Old.ContainsKey($key)
        $newKnown = $New.ContainsKey($key)
        $missingValue = if ($key -match $undoComparisonListed) { '(absent)' } else { '(not captured)' }
        $was = if ($oldKnown) { $Old[$key] } else { $missingValue }
        $now = if ($newKnown) { $New[$key] } else { $missingValue }
        $incomplete = ((-not ($oldKnown -and $newKnown)) -and $key -notmatch $undoComparisonListed) -or
            (Test-Unreadable $was) -or (Test-Unreadable $now)
        if ($incomplete -or $was -cne $now) {
            [pscustomobject]@{ Key = $key; Was = $was; Now = $now; Incomplete = $incomplete; Tweaks = Find-Owners $Owners $key }
        }
    }
}
