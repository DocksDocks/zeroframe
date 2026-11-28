using Zeroframe.Core.Checklist;
using Zeroframe.Core.Games.Valorant;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public sealed class ChecklistInputLinkTests
{
    [Fact]
    public void Half_duplex_is_reported_when_advanced_adapter_properties_cannot_be_read()
    {
        var sources = new FakeChecklistSources();
        sources.Route = sources.Route! with { Duplex = LinkDuplex.Half };
        var platform = new FakePlatform().Context with { NetAdapters = new UnreadableNetAdapters() };

        var items = Build(sources, platform).Items;

        var speed = Assert.Single(items, item => item.Id == "network.link-speed");
        Assert.Equal(ChecklistStatus.Action, speed.Status);
        Assert.Equal("1 Gbps, half duplex", speed.Detected);
    }

    [Theory]
    [InlineData(60UL, 0UL)]
    [InlineData(0UL, 1UL)]
    public void Cumulative_ethernet_errors_do_not_establish_a_current_fault(ulong receiveErrors, ulong sendErrors)
    {
        var sources = new FakeChecklistSources();
        var route = sources.Route!;
        sources.Route = route with { Counters = route.Counters! with { ReceiveErrors = receiveErrors, SendErrors = sendErrors } };

        var items = Build(sources).Items;

        Assert.DoesNotContain(items, item => item.Id == "network.link-errors");
        Assert.Contains(items, item => item.Id == "network.link-speed");
    }

    [Fact]
    public void A_supported_zero_error_reading_labels_successful_packets_separately()
    {
        var sources = new FakeChecklistSources();
        var route = sources.Route!;
        sources.Route = route with { Counters = route.Counters! with { Received = 1_200, Sent = 34 } };
        var item = Assert.Single(Build(sources).Items, item => item.Id == "network.link-errors");
        Assert.Equal(ChecklistStatus.Ok, item.Status);
        Assert.True(item.Optional);
        Assert.Equal("0 adapter errors; 1,234 successful packets", item.Detected);

        sources.Route = route with { Counters = route.Counters! with { Received = 0, Sent = 0 } };
        Assert.DoesNotContain(Build(sources).Items, item => item.Id == "network.link-errors");

        sources.Route = route with { Counters = null };
        Assert.DoesNotContain(Build(sources).Items, item => item.Id == "network.link-errors");
    }

    private static ChecklistReport Build(FakeChecklistSources sources, PlatformContext? platform = null)
    {
        using var root = new TempFolder();
        return new ChecklistBuilder(platform ?? new FakePlatform().Context, sources, ChecklistCatalog.LoadEmbedded(),
            [new(ValorantModule.Instance, root.Root)]).Build(new HashSet<string>());
    }

    private sealed class UnreadableNetAdapters : INetAdapters
    {
        public IReadOnlyList<NetAdapterProperty> Get(string keyword) => throw new TimeoutException();
        public void Set(string adapter, string keyword, string value) => throw new NotSupportedException();
        public void Refresh() => throw new NotSupportedException();
    }
}
