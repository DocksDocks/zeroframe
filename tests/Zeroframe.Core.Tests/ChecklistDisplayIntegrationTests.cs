using Zeroframe.Core.Checklist;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class ChecklistDisplayIntegrationTests
{
    private static readonly ChecklistCatalog Catalog = ChecklistCatalog.LoadEmbedded();

    [Fact]
    public void Refresh_names_the_primary_display_and_uses_only_comparable_driver_rates()
    {
        using var profile = new TempFolder();
        var sources = new FakeChecklistSources();
        var primary = sources.Screens[0] with { Name = "Primary monitor", Primary = true, RefreshHz = 144, MaxRefreshHz = 360 };
        var extended = primary with { Name = "Extended monitor", Device = @"\\.\DISPLAY2", Primary = false };
        sources.Screens[0] = extended;
        sources.Screens.Add(primary);
        sources.RefreshRates[primary.Device] = new(60, 120);
        sources.RefreshRates[extended.Device] = new(90, 180);
        var builder = new ChecklistBuilder(new FakePlatform().Context, sources, Catalog, [new(ValorantModule.Instance, profile.Root)]);

        var row = Assert.Single(builder.Build(new HashSet<string>()).Items, item => item.Id == "monitor.refresh");
        Assert.Equal(ChecklistStatus.Action, row.Status);
        Assert.Equal(@"Primary monitor (\\.\DISPLAY1): 60 Hz of 120 Hz", row.Detected);
        Assert.Null(row.Tweak);
        Assert.DoesNotContain("Setup", string.Join(' ', row.Steps.Append(row.Note)), StringComparison.OrdinalIgnoreCase);
        Assert.Contains(row.Steps, step => step.Contains("Advanced display", StringComparison.Ordinal));

        sources.RefreshRates.Remove(primary.Device);
        Assert.DoesNotContain(builder.Build(new HashSet<string>()).Items, item => item.Id == "monitor.refresh");
    }

    [Fact]
    public void Metadata_and_nvidia_state_for_a_secondary_source_do_not_replace_an_unverified_primary()
    {
        using var profile = new TempFolder();
        var sources = new FakeChecklistSources();
        var screen = sources.Screens[0];
        sources.Screens[0] = screen with { Primary = false };
        var builder = new ChecklistBuilder(new FakePlatform().Context, sources, Catalog, [new(ValorantModule.Instance, profile.Root)]);

        var report = builder.Build(new HashSet<string>());

        Assert.DoesNotContain(report.Items, item => item.Id is
            "monitor.displayport" or "monitor.refresh" or "nvidia.gsync" or "nvidia.color" or "nvidia.scaling");
        Assert.NotNull(report.PortHistory);
    }

    [Fact]
    public void Detected_NVIDIA_display_settings_without_SDR_evidence_do_not_emit_color_advice()
    {
        using var profile = new TempFolder();
        var sources = new FakeChecklistSources();
        sources.Screens[0] = sources.Screens[0] with { Primary = true };
        var report = new ChecklistBuilder(new FakePlatform().Context, sources, Catalog, [new(ValorantModule.Instance, profile.Root)])
            .Build(new HashSet<string>());

        Assert.Contains(report.Items, item => item.Id == "nvidia.scaling");
        Assert.DoesNotContain(report.Items, item => item.Id == "nvidia.color");
    }
}
