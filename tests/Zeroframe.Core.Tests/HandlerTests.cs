using Zeroframe.Core.Engine;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Tests.Fakes;

namespace Zeroframe.Core.Tests;

public class HandlerTests
{
    [Fact]
    public void Disabled_counts_as_done_for_a_manual_target()
    {
        var fake = new FakePlatform();
        fake.Services.State["WerSvc"] = new(ServiceStart.Disabled, Running: false);
        IOperationHandler handler = new ServiceHandler(fake.Context);
        var op = new ServiceOp { Name = "WerSvc", Start = ServiceStart.Manual };

        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(op).Status);
        handler.Apply(op);
        Assert.Equal(0, fake.Services.SetStartCalls);
        Assert.Equal(ServiceStart.Disabled, fake.Services.State["WerSvc"].Start);
    }

    [Fact]
    public void Automatic_is_not_done_for_a_disabled_target()
    {
        var fake = new FakePlatform();
        fake.Services.State["DiagTrack"] = new(ServiceStart.Manual, Running: false);
        IOperationHandler handler = new ServiceHandler(fake.Context);

        Assert.Equal(OpStatus.Pending, handler.Evaluate(new ServiceOp { Name = "DiagTrack", Start = ServiceStart.Disabled }).Status);
    }

    [Fact]
    public void Settings_page_tokens_merge_with_existing_ones()
    {
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKLM, SettingsPageVisibilityHandler.KeyPath, SettingsPageVisibilityHandler.ValueName, RegValue.String("hide:windowsinsider"));
        IOperationHandler handler = new SettingsPageVisibilityHandler(fake.Context);
        var op = new SettingsPageVisibilityOp { Token = "home" };

        var snapshot = handler.Capture(op);
        handler.Apply(op);
        Assert.Equal("hide:windowsinsider;home", Read(fake));

        handler.Restore(op, snapshot);
        Assert.Equal("hide:windowsinsider", Read(fake));
    }

    [Fact]
    public void Showonly_policies_are_left_alone()
    {
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKLM, SettingsPageVisibilityHandler.KeyPath, SettingsPageVisibilityHandler.ValueName, RegValue.String("showonly:display"));
        IOperationHandler handler = new SettingsPageVisibilityHandler(fake.Context);

        Assert.Equal(OpStatus.NotApplicable, handler.Evaluate(new SettingsPageVisibilityOp { Token = "home" }).Status);
    }

    [Fact]
    public void Accessibility_flags_keep_their_string_type_and_other_bits()
    {
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKCU, @"Control Panel\Accessibility\StickyKeys", "Flags", RegValue.String("510"));
        IOperationHandler handler = new RegistryFlagsHandler(fake.Context);

        handler.Apply(new RegistryFlagsOp { Hive = RegHive.HKCU, Path = @"Control Panel\Accessibility\StickyKeys", Name = "Flags", Clear = 4 });

        Assert.Equal(RegValue.String("506"), fake.Registry.Get(RegHive.HKCU, @"Control Panel\Accessibility\StickyKeys", "Flags"), RegValueComparer.Instance);
    }

    [Fact]
    public void Binary_flags_change_only_their_bits_and_undo_puts_back_only_those()
    {
        const string path = @"Control Panel\Desktop", name = "UserPreferencesMask";
        var fake = new FakePlatform();
        fake.Registry.Set(RegHive.HKCU, path, name, RegValue.Binary(Convert.FromHexString("9E3E078012000000")));
        IOperationHandler handler = new RegistryFlagsHandler(fake.Context);
        // Menu, combo box, list box, selection fade and tooltip animation: bits 1-3, 10 and 11.
        var op = new RegistryFlagsOp { Hive = RegHive.HKCU, Path = path, Name = name, Clear = 0xC0E };

        var snapshot = handler.Capture(op);
        handler.Apply(op);

        Assert.Equal(RegValue.Binary(Convert.FromHexString("9032078012000000")), fake.Registry.Get(RegHive.HKCU, path, name), RegValueComparer.Instance);
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(op).Status);

        // The user turns the cursor shadow (bit 13) and a setting in the fifth byte off before undoing.
        fake.Registry.Set(RegHive.HKCU, path, name, RegValue.Binary(Convert.FromHexString("9012078010000000")));
        handler.Restore(op, snapshot);

        Assert.Equal(RegValue.Binary(Convert.FromHexString("9E1E078010000000")), fake.Registry.Get(RegHive.HKCU, path, name), RegValueComparer.Instance);
    }

    [Fact]
    public void Hibernation_undo_turns_it_back_on_only_when_it_was_on()
    {
        var fake = new FakePlatform();
        IOperationHandler handler = new HibernationHandler(fake.Context);
        var op = new HibernationOp { Enabled = false };

        Assert.Equal(OpStatus.Pending, handler.Evaluate(op).Status);
        var snapshot = handler.Capture(op);
        handler.Apply(op);
        Assert.False(fake.Power.Hibernation);
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(op).Status);

        handler.Restore(op, snapshot);
        Assert.True(fake.Power.Hibernation);
        // Back as it was: no second powercfg run to create the file again.
        handler.Restore(op, snapshot);
        Assert.Equal(2, fake.Power.HibernationCalls);
    }

    [Fact]
    public void Firewall_rule_undo_removes_only_its_own_rule()
    {
        var fake = new FakePlatform();
        var windows = new FirewallRule("Microsoft-Windows-Unified-Telemetry-Client", "Connected User Experiences and Telemetry", "DiagTrack",
            Outbound: true, Block: false, Enabled: true);
        fake.Firewall.Rules[windows.Name] = windows;
        IOperationHandler handler = new FirewallRuleHandler(fake.Context);
        var op = new FirewallRuleOp { Name = "Zeroframe-Block-DiagTrack", DisplayName = "Zeroframe: block DiagTrack", Service = "DiagTrack" };

        Assert.Equal(OpStatus.Pending, handler.Evaluate(op).Status);
        var snapshot = handler.Capture(op);
        handler.Apply(op);

        Assert.Equal(new FirewallRule(op.Name, op.DisplayName, "DiagTrack", Outbound: true, Block: true, Enabled: true), fake.Firewall.Rules[op.Name]);
        Assert.Equal(OpStatus.Satisfied, handler.Evaluate(op).Status);

        handler.Restore(op, snapshot);

        Assert.Equal([windows], fake.Firewall.Rules.Values);
    }

    [Fact]
    public void Firewall_rule_changed_in_the_console_is_replaced_and_undo_puts_it_back()
    {
        var fake = new FakePlatform();
        var op = new FirewallRuleOp { Name = "Zeroframe-Block-DiagTrack", DisplayName = "Zeroframe: block DiagTrack", Service = "DiagTrack" };
        var disabled = new FirewallRule(op.Name, op.DisplayName, "DiagTrack", Outbound: true, Block: true, Enabled: false);
        fake.Firewall.Rules[op.Name] = disabled;
        IOperationHandler handler = new FirewallRuleHandler(fake.Context);

        Assert.Equal(OpStatus.Pending, handler.Evaluate(op).Status);
        var snapshot = handler.Capture(op);
        handler.Apply(op);
        Assert.True(fake.Firewall.Rules[op.Name].Enabled);

        handler.Restore(op, snapshot);

        Assert.Equal(disabled, fake.Firewall.Rules[op.Name]);
    }

    [Fact]
    public void Firewall_rule_narrowed_in_the_console_is_replaced_and_undo_puts_back_its_profile_and_description()
    {
        var fake = new FakePlatform();
        var op = new FirewallRuleOp { Name = "Zeroframe-Block-DiagTrack", DisplayName = "Zeroframe: block DiagTrack", Service = "DiagTrack" };
        // Still enabled, but only on the Private profile: DiagTrack gets out on Domain and Public networks.
        var narrowed = new FirewallRule(op.Name, op.DisplayName, "DiagTrack", Outbound: true, Block: true, Enabled: true, Profile: "Private",
            Description: "Mine now");
        fake.Firewall.Rules[op.Name] = narrowed;
        IOperationHandler handler = new FirewallRuleHandler(fake.Context);

        var evaluation = handler.Evaluate(op);
        Assert.Equal((OpStatus.Pending, "block DiagTrack outbound, on Private"), (evaluation.Status, evaluation.Current));
        var snapshot = handler.Capture(op);
        handler.Apply(op);
        Assert.Equal(("Any", FirewallRule.ZeroframeDescription), (fake.Firewall.Rules[op.Name].Profile, fake.Firewall.Rules[op.Name].Description));

        handler.Restore(op, snapshot);

        Assert.Equal(narrowed, fake.Firewall.Rules[op.Name]);
    }

    [Fact]
    public void Firewall_rule_only_relabeled_in_the_console_still_reads_as_applied()
    {
        var fake = new FakePlatform();
        var op = new FirewallRuleOp { Name = "Zeroframe-Block-DiagTrack", DisplayName = "Zeroframe: block DiagTrack", Service = "DiagTrack" };
        // Still blocks DiagTrack on every profile: only the name the console shows and the description changed.
        fake.Firewall.Rules[op.Name] = new FirewallRule(op.Name, "Block telemetry", "DiagTrack", Outbound: true, Block: true, Enabled: true,
            Description: "Mine now");
        IOperationHandler handler = new FirewallRuleHandler(fake.Context);

        var evaluation = handler.Evaluate(op);

        Assert.Equal((OpStatus.Satisfied, "block DiagTrack outbound"), (evaluation.Status, evaluation.Current));
    }

    [Fact]
    public void Firewall_rule_with_conditions_undo_cant_make_again_is_left_alone()
    {
        var fake = new FakePlatform();
        var op = new FirewallRuleOp { Name = "Zeroframe-Block-DiagTrack", DisplayName = "Zeroframe: block DiagTrack", Service = "DiagTrack" };
        var filtered = new FirewallRule(op.Name, op.DisplayName, "DiagTrack", Outbound: true, Block: true, Enabled: true, OtherConditions: true);
        fake.Firewall.Rules[op.Name] = filtered;
        IOperationHandler handler = new FirewallRuleHandler(fake.Context);

        Assert.Equal(OpStatus.Pending, handler.Evaluate(op).Status);
        Assert.Contains("can't put back", Assert.Throws<InvalidOperationException>(() => handler.Capture(op)).Message);
        Assert.Equal(filtered, fake.Firewall.Rules[op.Name]);
    }

    [Fact]
    public void Firewall_rule_snapshots_from_older_journals_read_the_rule_Zeroframe_made_then()
    {
        var old = System.Text.Json.Nodes.JsonNode.Parse("""
            {"previous":{"name":"Zeroframe-Block-DiagTrack","displayName":"Zeroframe: block DiagTrack","service":"DiagTrack","outbound":true,"block":true,"enabled":false}}
            """);

        var snapshot = System.Text.Json.JsonSerializer.Deserialize<FirewallRuleSnapshot>(old, ZeroframeJson.Options);

        Assert.Equal(new FirewallRule("Zeroframe-Block-DiagTrack", "Zeroframe: block DiagTrack", "DiagTrack", Outbound: true, Block: true,
            Enabled: false, Profile: "Any", Description: "Added by Zeroframe.", OtherConditions: false), snapshot?.Previous);
    }

    [Fact]
    public void Pointer_acceleration_off_keeps_the_speed()
    {
        var fake = new FakePlatform();
        fake.Pointer.State = new([6, 10, 1], 12);
        IOperationHandler handler = new PointerHandler(fake.Context);

        handler.Apply(new PointerOp { Acceleration = false });

        Assert.Equal(new[] { 0, 0, 0 }, fake.Pointer.State.Mouse);
        Assert.Equal(12u, fake.Pointer.State.Speed);
    }

    [Fact]
    public void Memory_compression_says_how_much_is_compressed_now()
    {
        var fake = new FakePlatform();
        IOperationHandler handler = new MemoryAgentHandler(fake.Context);
        var op = new MemoryAgentOp { MemoryCompression = false };

        fake.MemoryAgent.Compressed = 412UL << 20;
        var evaluation = handler.Evaluate(op);
        Assert.Equal((OpStatus.Pending, "on", "off"), (evaluation.Status, evaluation.Current, evaluation.Target));
        Assert.Equal("Compressed memory now: 412 MB.", evaluation.Note);

        fake.MemoryAgent.Compressed = 3UL << 29;
        Assert.Equal("Compressed memory now: 1.5 GB.", handler.Evaluate(op).Note);

        // Without the Memory Compression process Windows has nothing to say.
        fake.MemoryAgent.Compressed = null;
        Assert.Null(handler.Evaluate(op).Note);
    }

    [Fact]
    public void The_compressed_memory_is_read_without_admin()
    {
        var compressed = new WindowsMemoryAgent().CompressedBytes();

        if (compressed is { } bytes)
            Assert.InRange(bytes, 0UL, (ulong)GC.GetGCMemoryInfo().TotalAvailableMemoryBytes);
    }

    private static string? Read(FakePlatform fake) =>
        fake.Registry.Get(RegHive.HKLM, SettingsPageVisibilityHandler.KeyPath, SettingsPageVisibilityHandler.ValueName)?.ToNative() as string;

    private sealed class RegValueComparer : IEqualityComparer<RegValue?>
    {
        public static readonly RegValueComparer Instance = new();

        public bool Equals(RegValue? x, RegValue? y) => x is null ? y is null : y is not null && x.SameAs(y);

        public int GetHashCode(RegValue? obj) => 0;
    }
}
