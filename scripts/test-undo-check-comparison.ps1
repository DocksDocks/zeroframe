$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'undo-check-comparison.ps1')
$unknown = @{'registry:HKCU\Software\Fixture\Name' = "(can't read: fixture denied)"}
$staleService = @{'service:mock' = "start (can't read: fixture denied)"}
$readable = @{'registry:HKCU\Software\Fixture\Name' = 'dword 0x00000001'}
$other = @{'registry:HKCU\Software\Fixture\Name' = 'dword 0x00000000'}
$knownAbsent = @{'registry:HKCU\Software\Fixture\Name' = '(absent)'}
$listedPresent = @{'appx:test.fixture' = 'installed'}
$plan = '4dd5415c-ab31-4d18-830b-c45508f2c5c0'
$listedPlan = @{"power-plan:$plan" = 'fixture'; "power:$plan\group\setting\AC" = '0x001'}
$empty = @{}
function Check($name, $before, $after, [int]$gaps, [int]$diff) {
    $result = @(Compare-Snapshot $before $after @{})
    if (@($result | Where-Object { $_.Incomplete }).Count -ne $gaps -or @($result | Where-Object { -not $_.Incomplete }).Count -ne $diff) {
        throw "Unexpected result for $name"
    }
}
Check 'matching real observation' $readable $readable 0 0
Check 'matching absence' $knownAbsent $knownAbsent 0 0
Check 'matching read errors' $unknown $unknown 1 0
Check 'legacy service read errors' $staleService $staleService 1 0
Check 'read error vs value' $unknown $readable 1 0
Check 'missing targeted observation' $readable $empty 1 0
Check 'value vs known absence' $readable $knownAbsent 0 1
Check 'observed difference' $readable $other 0 1
Check 'listed app missing is absent' $listedPresent $empty 0 1
Check 'missing plan produces one macro difference' $listedPlan $empty 0 1
$owner = @(Compare-Snapshot $readable $other @{'registry:HKCU\Software\Fixture\Name' = @('fixture-tweak')})
if ($owner.Count -ne 1 -or $owner[0].Tweaks -ne 'fixture-tweak') { throw 'owner not retained' }
'Undo snapshot comparison: eleven fixture cases passed.'
