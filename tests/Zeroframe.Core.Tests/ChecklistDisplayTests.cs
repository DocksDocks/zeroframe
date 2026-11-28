using Zeroframe.Core.Platform.Windows;
using static Zeroframe.Core.Platform.Windows.NativeMethods;

namespace Zeroframe.Core.Tests;

public sealed class ChecklistDisplayTests
{
    [Fact]
    public void Two_targets_on_one_source_are_not_refresh_candidates()
    {
        var first = ActivePath(source: 1, target: 10, modeIndex: 0);
        var clone = ActivePath(source: 1, target: 11, modeIndex: 0);

        Assert.Empty(WindowsChecklistSources.RefreshCandidates([first, clone], [SourceMode(first)]));
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void Distinct_sources_at_the_same_position_are_excluded_even_if_one_target_is_unavailable(bool cloneAvailable)
    {
        var first = VirtualPath(source: 1, target: 10, modeIndex: 1);
        var clone = VirtualPath(source: 2, target: 11, modeIndex: 2, targetAvailable: cloneAvailable);
        var extended = VirtualPath(source: 3, target: 12, modeIndex: 3);

        var candidates = WindowsChecklistSources.RefreshCandidates([first, clone, extended],
            [default, SourceMode(first), SourceMode(clone), SourceMode(extended, x: 1080)]);

        Assert.Equal(extended, Assert.Single(candidates));
    }

    [Fact]
    public void An_active_but_unavailable_target_is_not_a_refresh_candidate()
    {
        var path = ActivePath(source: 1, target: 10, modeIndex: 0, targetAvailable: false);

        Assert.Empty(WindowsChecklistSources.RefreshCandidates([path], [SourceMode(path)]));
    }

    [Fact]
    public void One_target_reported_by_two_sources_cannot_be_mapped_to_either()
    {
        var primary = ActivePath(source: 1, target: 10, modeIndex: 0);
        var duplicate = ActivePath(source: 2, target: 10, modeIndex: 1);

        Assert.Empty(WindowsChecklistSources.RefreshCandidates([primary, duplicate],
            [SourceMode(primary), SourceMode(duplicate, x: 1080)]));
    }

    [Theory]
    [InlineData(-1080, 0)]
    [InlineData(0, -1920)]
    public void The_same_source_id_on_different_adapters_can_have_independent_targets(int x, int y)
    {
        var primary = ActivePath(source: 1, target: 10, modeIndex: 0);
        var extended = ActivePath(source: 1, target: 11, modeIndex: 1, adapterHighPart: 1);

        var candidates = WindowsChecklistSources.RefreshCandidates([primary, extended], [SourceMode(primary), SourceMode(extended, x, y)]);

        Assert.Equal(new[] { 10u, 11u }, candidates.Select(path => path.TargetInfo.Id).Order());
    }

    [Theory]
    [InlineData(ModeIdxInvalid)]
    [InlineData(1u)]
    public void A_missing_source_mode_cannot_identify_a_refresh_candidate(uint modeIndex)
    {
        var path = ActivePath(source: 1, target: 10, modeIndex: modeIndex);

        Assert.Empty(WindowsChecklistSources.RefreshCandidates([path], [SourceMode(path)]));
    }

    [Fact]
    public void A_packed_index_hole_on_an_active_path_cannot_rule_out_a_virtual_clone()
    {
        var primary = VirtualPath(source: 1, target: 10, modeIndex: 1);
        var unmapped = VirtualPath(source: 2, target: 11, modeIndex: ushort.MaxValue);
        DisplayConfigModeInfo[] modes = [default, SourceMode(primary)];

        Assert.Equal(primary, Assert.Single(WindowsChecklistSources.RefreshCandidates([primary], modes)));
        Assert.Empty(WindowsChecklistSources.RefreshCandidates([primary, unmapped], modes));
    }

    [Theory]
    [InlineData(ModeInfoTypeTarget, 1u, 0)]
    [InlineData(ModeInfoTypeSource, 2u, 0)]
    [InlineData(ModeInfoTypeSource, 1u, 1)]
    public void A_mode_for_a_different_type_or_source_does_not_map_the_target(uint modeType, uint modeSource, int adapterHighPart)
    {
        var path = ActivePath(source: 1, target: 10, modeIndex: 0);
        var mismatched = SourceMode(path);
        mismatched.InfoType = modeType;
        mismatched.Id = modeSource;
        mismatched.AdapterId.HighPart = adapterHighPart;

        Assert.Empty(WindowsChecklistSources.RefreshCandidates([path], [mismatched]));
    }

    [Fact]
    public void A_single_portrait_target_compares_60_Hz_to_120_Hz_and_ignores_noncomparable_higher_rates()
    {
        var path = ActivePath(source: 1, target: 10, modeIndex: 0);
        path.TargetInfo.Rotation = Rotate90;
        Assert.Equal(path, Assert.Single(WindowsChecklistSources.RefreshCandidates([path], [SourceMode(path)])));

        var current = PortraitMode(60);
        var rates = WindowsChecklistSources.CompareRefreshRates(current,
        [
            PortraitMode(240) with { PelsWidth = 1920 },
            PortraitMode(240) with { PelsHeight = 1080 },
            PortraitMode(240) with { BitsPerPel = 24 },
            PortraitMode(240) with { DisplayFlags = DmInterlaced },
            PortraitMode(240) with { PelsWidth = 1920, Fields = current.Fields & ~DmDisplayFrequency },
            current,
            PortraitMode(120),
        ]);

        Assert.Equal<(uint, uint)?>((60u, 120u), rates);
    }

    [Fact]
    public void Only_a_comparable_enumerated_mode_can_verify_the_current_rate()
    {
        var current = PortraitMode(60);

        Assert.Null(WindowsChecklistSources.CompareRefreshRates(current, []));
        Assert.Null(WindowsChecklistSources.CompareRefreshRates(current, [PortraitMode(120) with { DisplayFlags = DmInterlaced }]));
        Assert.Equal<(uint, uint)?>((60u, 60u), WindowsChecklistSources.CompareRefreshRates(current, [current]));
    }

    [Theory]
    [InlineData(DmPelsWidth)]
    [InlineData(DmPelsHeight)]
    [InlineData(DmBitsPerPel)]
    [InlineData(DmDisplayFlags)]
    [InlineData(DmDisplayFrequency)]
    public void Unreported_fields_in_either_mode_cannot_prove_comparability(uint field)
    {
        var current = PortraitMode(60);
        var higher = PortraitMode(120);

        Assert.Null(WindowsChecklistSources.CompareRefreshRates(current with { Fields = current.Fields & ~field }, [higher]));
        Assert.Null(WindowsChecklistSources.CompareRefreshRates(current, [higher with { Fields = higher.Fields & ~field }]));
    }

    [Theory]
    [InlineData(DmPelsWidth)]
    [InlineData(DmPelsHeight)]
    [InlineData(DmBitsPerPel)]
    [InlineData(DmDisplayFlags)]
    [InlineData(DmDisplayFrequency)]
    public void An_incomplete_possibly_faster_mode_prevents_a_highest_rate_claim(uint field)
    {
        var current = PortraitMode(60);
        var faster = PortraitMode(240) with { Fields = current.Fields & ~field };
        if (field == DmPelsWidth)
            faster.PelsWidth = 1920; // An unreported field cannot establish a mismatch.

        Assert.Null(WindowsChecklistSources.CompareRefreshRates(current, [current, PortraitMode(120), faster]));
        Assert.Null(WindowsChecklistSources.CompareRefreshRates(current, [faster, current, PortraitMode(120)]));
    }

    [Fact]
    public void An_incomplete_mode_with_an_explicit_lower_rate_cannot_change_the_maximum()
    {
        var current = PortraitMode(60);
        var incomplete = PortraitMode(75) with { Fields = current.Fields & ~DmDisplayFlags };

        Assert.Equal<(uint, uint)?>((60u, 120u), WindowsChecklistSources.CompareRefreshRates(current, [incomplete, PortraitMode(120)]));
    }

    [Theory]
    [InlineData(0u)]
    [InlineData(1u)]
    public void A_driver_default_in_either_mode_is_not_an_explicit_rate(uint defaultFrequency)
    {
        Assert.Null(WindowsChecklistSources.CompareRefreshRates(PortraitMode(defaultFrequency), [PortraitMode(120)]));
        Assert.Null(WindowsChecklistSources.CompareRefreshRates(PortraitMode(60), [PortraitMode(defaultFrequency)]));
    }

    private static DisplayConfigPathInfo ActivePath(uint source, uint target, uint modeIndex, bool targetAvailable = true, int adapterHighPart = 0)
    {
        var adapter = new Luid { LowPart = 7, HighPart = adapterHighPart };
        return new()
        {
            Flags = DisplayPathActive,
            SourceInfo = new() { AdapterId = adapter, Id = source, ModeInfoIdx = modeIndex },
            TargetInfo = new() { AdapterId = adapter, Id = target, ModeInfoIdx = ModeIdxInvalid, TargetAvailable = targetAvailable ? 1 : 0 },
        };
    }

    private static DisplayConfigPathInfo VirtualPath(uint source, uint target, ushort modeIndex, bool targetAvailable = true)
    {
        // DISPLAYCONFIG_PATH_SOURCE_INFO encodes sourceModeInfoIdx above the 16-bit cloneGroupId.
        var path = ActivePath(source, target, ((uint)modeIndex << 16) | ushort.MaxValue, targetAvailable);
        path.Flags |= DisplayPathSupportsVirtualMode;
        return path;
    }

    private static DisplayConfigModeInfo SourceMode(DisplayConfigPathInfo path, int x = 0, int y = 0) => new()
    {
        InfoType = ModeInfoTypeSource,
        Id = path.SourceInfo.Id,
        AdapterId = path.SourceInfo.AdapterId,
        SourceMode = new() { Width = 1080, Height = 1920, PositionX = x, PositionY = y },
    };

    private static DevMode PortraitMode(uint hz) => new()
    {
        Fields = DmPelsWidth | DmPelsHeight | DmBitsPerPel | DmDisplayFlags | DmDisplayFrequency,
        PelsWidth = 1080,
        PelsHeight = 1920,
        BitsPerPel = 32,
        DisplayFrequency = hz,
    };
}
