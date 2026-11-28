using System.Globalization;
using System.Numerics;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

public sealed record RegistryFlagsSnapshot(RegValue? Previous);

/// <summary>
/// Bit edits on a numeric value; every bit outside Clear and Set stays as the user had it. In a binary value bit n is bit
/// n % 8 of byte n / 8, as Microsoft numbers UserPreferencesMask's bits, so the ops reach its first four bytes.
/// </summary>
public sealed class RegistryFlagsHandler(PlatformContext platform) : OperationHandler<RegistryFlagsOp, RegistryFlagsSnapshot>(platform)
{
    public override string Describe(RegistryFlagsOp op) =>
        $"{RegistryHandler.FullPath(op.Hive, op.Path, op.Name)}: clear 0x{op.Clear:X}" + (op.Set != 0 ? $", set 0x{op.Set:X}" : "");

    public override OpEvaluation Evaluate(RegistryFlagsOp op)
    {
        var existing = Platform.Registry.Get(op.Hive, op.Path, op.Name);
        if (existing is null && op.CreateWhenMissing)
            return OpEvaluation.Of(false, "not set", Target(op, 0).ToString(CultureInfo.InvariantCulture));
        if (Number(existing) is not { } current)
            return OpEvaluation.NotApplicable("Value not present");
        var target = Target(op, current);
        // A binary value shows whole: its later bytes are other settings.
        if (existing!.Kind == RegKind.Binary)
            return OpEvaluation.Of(current == target, existing.Display(), WithNumber(existing, target).Display());
        return OpEvaluation.Of(current == target, current.ToString(CultureInfo.InvariantCulture), target.ToString(CultureInfo.InvariantCulture));
    }

    public override RegistryFlagsSnapshot Capture(RegistryFlagsOp op) => new(Platform.Registry.Get(op.Hive, op.Path, op.Name));

    public override void Apply(RegistryFlagsOp op)
    {
        var existing = Platform.Registry.Get(op.Hive, op.Path, op.Name);
        var result = Result(op, existing)
            ?? throw new InvalidOperationException($"{Describe(op)}: {(existing is null ? "value not present" : "value isn't a number")}.");
        Platform.Registry.Set(op.Hive, op.Path, op.Name, result);
    }

    /// <summary>
    /// The value the op leaves in place of <paramref name="existing"/>, in its type; null when the op can't apply: the value is
    /// absent (and the op doesn't create it) or isn't a number.
    /// </summary>
    internal static RegValue? Result(RegistryFlagsOp op, RegValue? existing) =>
        existing is null ? (op.CreateWhenMissing ? RegValue.Dword(Target(op, 0)) : null)
        : Number(existing) is { } current ? WithNumber(existing, Target(op, current))
        : null;

    public override void Restore(RegistryFlagsOp op, RegistryFlagsSnapshot snapshot)
    {
        if (snapshot.Previous is not { } previous)
        {
            // Only CreateWhenMissing writes a value that wasn't there.
            if (op.CreateWhenMissing)
                Platform.Registry.Delete(op.Hive, op.Path, op.Name);
            return;
        }
        // Put back only the bits this op touched; the others may have changed since.
        var mask = op.Clear | op.Set;
        var now = Platform.Registry.Get(op.Hive, op.Path, op.Name);
        if (Number(now) is { } current && Number(previous) is { } before)
            previous = WithNumber(now!.Kind == previous.Kind ? now : previous, (current & ~mask) | (before & mask));
        Platform.Registry.Set(op.Hive, op.Path, op.Name, previous);
    }

    private static uint Target(RegistryFlagsOp op, uint current) => (current & ~op.Clear) | op.Set;

    private static uint? Number(RegValue? value) => value?.ToNative() switch
    {
        uint dword => dword,
        string text when uint.TryParse(text, NumberStyles.Integer, CultureInfo.InvariantCulture, out var parsed) => parsed,
        byte[] bytes => bytes.Take(4).Select((b, i) => (uint)b << (8 * i)).Aggregate(0u, (sum, b) => sum | b),
        _ => null,
    };

    /// <summary>
    /// <paramref name="value"/> in <paramref name="like"/>'s type: accessibility flags are REG_SZ numbers, UserPreferencesMask
    /// is binary, others are DWORDs. A binary value keeps its bytes past the fourth, and grows only for a bit it lacks.
    /// </summary>
    private static RegValue WithNumber(RegValue like, uint value)
    {
        switch (like.ToNative())
        {
            case byte[] bytes:
                var result = new byte[Math.Max(bytes.Length, (32 - BitOperations.LeadingZeroCount(value) + 7) / 8)];
                bytes.CopyTo(result, 0);
                for (var i = 0; i < Math.Min(4, result.Length); i++)
                    result[i] = (byte)(value >> (8 * i));
                return RegValue.Binary(result);
            case string:
                return RegValue.String(value.ToString(CultureInfo.InvariantCulture));
            default:
                return RegValue.Dword(value);
        }
    }
}

/// <param name="Previous">The token's value before; null when the token was absent.</param>
public sealed record DirectXGlobalSettingSnapshot(string? Previous, bool ValueExisted);

/// <summary>
/// Edits one token of HKCU\Software\Microsoft\DirectX\UserGpuPreferences\DirectXUserGlobalSettings
/// ("SwapEffectUpgradeEnable=1;AutoHDREnable=0;"). Other tokens, such as VRR, are preserved.
/// </summary>
public sealed class DirectXGlobalSettingHandler(PlatformContext platform) : OperationHandler<DirectXGlobalSettingOp, DirectXGlobalSettingSnapshot>(platform)
{
    internal const string KeyPath = @"Software\Microsoft\DirectX\UserGpuPreferences";
    internal const string ValueName = "DirectXUserGlobalSettings";

    public override string Describe(DirectXGlobalSettingOp op) => $"DirectX global setting {op.Name}={op.Value}";

    public override OpEvaluation Evaluate(DirectXGlobalSettingOp op)
    {
        var tokens = Parse(Read());
        var current = tokens.Find(t => t.Name.Equals(op.Name, StringComparison.OrdinalIgnoreCase)).Value;
        return OpEvaluation.Of(current == op.Value, current is null ? "(default)" : current, op.Value);
    }

    public override DirectXGlobalSettingSnapshot Capture(DirectXGlobalSettingOp op)
    {
        var raw = Read();
        return new(Parse(raw).Find(t => t.Name.Equals(op.Name, StringComparison.OrdinalIgnoreCase)).Value, raw is not null);
    }

    public override void Apply(DirectXGlobalSettingOp op) => Write(op.Name, op.Value, deleteWhenEmpty: false);

    public override void Restore(DirectXGlobalSettingOp op, DirectXGlobalSettingSnapshot snapshot) =>
        Write(op.Name, snapshot.Previous, deleteWhenEmpty: !snapshot.ValueExisted);

    private void Write(string name, string? value, bool deleteWhenEmpty)
    {
        var tokens = Parse(Read());
        tokens.RemoveAll(t => t.Name.Equals(name, StringComparison.OrdinalIgnoreCase));
        if (value is not null)
            tokens.Add((name, value));
        if (tokens.Count == 0 && deleteWhenEmpty)
            Platform.Registry.Delete(RegHive.HKCU, KeyPath, ValueName);
        else
            Platform.Registry.Set(RegHive.HKCU, KeyPath, ValueName, RegValue.String(string.Concat(tokens.Select(t => $"{t.Name}={t.Value};"))));
    }

    private string? Read() =>
        Platform.Registry.Get(RegHive.HKCU, KeyPath, ValueName) is { Kind: RegKind.String } value ? (string)value.ToNative() : null;

    private static List<(string Name, string? Value)> Parse(string? raw) =>
        (raw ?? "").Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .Select(t => t.Split('=', 2))
            .Select(p => (p[0], p.Length > 1 ? p[1] : (string?)""))
            .ToList();
}

public sealed record PointerSnapshot(int[] Mouse, uint Speed);

public sealed class PointerHandler(PlatformContext platform) : OperationHandler<PointerOp, PointerSnapshot>(platform)
{
    // Windows' defaults for "Enhance pointer precision" on: thresholds 6 and 10, acceleration 1.
    private static readonly int[] AccelerationOn = [6, 10, 1];
    private static readonly int[] AccelerationOff = [0, 0, 0];

    public override string Describe(PointerOp op)
    {
        var parts = new List<string>();
        if (op.Acceleration is { } acceleration)
            parts.Add($"pointer precision {(acceleration ? "on" : "off")}");
        if (op.Speed is { } speed)
            parts.Add($"pointer speed {speed}");
        return "Mouse: " + string.Join(", ", parts);
    }

    public override OpEvaluation Evaluate(PointerOp op)
    {
        var state = Platform.Pointer.Get();
        var accelerating = state.Mouse[2] != 0;
        var satisfied = (op.Acceleration is null || op.Acceleration == accelerating) && (op.Speed is null || op.Speed == state.Speed);
        var current = $"precision {(accelerating ? "on" : "off")}, speed {state.Speed}";
        var target = $"precision {(op.Acceleration ?? accelerating ? "on" : "off")}, speed {op.Speed ?? state.Speed}";
        return OpEvaluation.Of(satisfied, current, target);
    }

    public override PointerSnapshot Capture(PointerOp op)
    {
        var state = Platform.Pointer.Get();
        return new PointerSnapshot(state.Mouse, state.Speed);
    }

    public override void Apply(PointerOp op)
    {
        var state = Platform.Pointer.Get();
        var mouse = op.Acceleration switch
        {
            true when state.Mouse[2] == 0 => AccelerationOn,
            false => AccelerationOff,
            _ => state.Mouse,
        };
        Platform.Pointer.Set(new PointerState(mouse, op.Speed ?? state.Speed));
    }

    // Only the parts this op changed, so undoing the acceleration tweak leaves the speed tweak in place.
    public override void Restore(PointerOp op, PointerSnapshot snapshot)
    {
        var state = Platform.Pointer.Get();
        Platform.Pointer.Set(new PointerState(
            op.Acceleration is null ? state.Mouse : snapshot.Mouse,
            op.Speed is null ? state.Speed : snapshot.Speed));
    }
}

public sealed record QosPolicySnapshot(QosPolicy? Previous);

public sealed class QosPolicyHandler(PlatformContext platform) : OperationHandler<QosPolicyOp, QosPolicySnapshot>(platform)
{
    public override string Describe(QosPolicyOp op) => $"QoS policy \"{op.Name}\": {op.AppPath} {op.Protocol} → DSCP {op.Dscp}";

    public override OpEvaluation Evaluate(QosPolicyOp op)
    {
        var current = Platform.Qos.Get(op.Name);
        var target = Target(op);
        return OpEvaluation.Of(current == target, current is null ? "none" : Text(current), Text(target));
    }

    public override QosPolicySnapshot Capture(QosPolicyOp op) => new(Platform.Qos.Get(op.Name));

    public override void Apply(QosPolicyOp op)
    {
        if (Platform.Qos.Get(op.Name) is not null)
            Platform.Qos.Remove(op.Name);
        Platform.Qos.Create(Target(op));
    }

    public override void Restore(QosPolicyOp op, QosPolicySnapshot snapshot)
    {
        if (Platform.Qos.Get(op.Name) is not null)
            Platform.Qos.Remove(op.Name);
        if (snapshot.Previous is { } previous)
            Platform.Qos.Create(previous);
    }

    private static QosPolicy Target(QosPolicyOp op) => new(op.Name, op.AppPath, op.Protocol, op.Dscp);

    private static string Text(QosPolicy p) => $"{p.AppPath} {p.Protocol} → DSCP {p.Dscp}";
}

public sealed record MemoryAgentSnapshot(bool MemoryCompression);

public sealed class MemoryAgentHandler(PlatformContext platform) : OperationHandler<MemoryAgentOp, MemoryAgentSnapshot>(platform)
{
    public override string Describe(MemoryAgentOp op) => $"Memory compression {(op.MemoryCompression ? "on" : "off")}";

    public override OpEvaluation Evaluate(MemoryAgentOp op)
    {
        var current = Platform.MemoryAgent.GetMemoryCompression();
        return OpEvaluation.Of(current == op.MemoryCompression, current ? "on" : "off", op.MemoryCompression ? "on" : "off", Compressed());
    }

    /// <summary>How much memory is compressed right now, so the details show what compression is doing; null when Windows can't say.</summary>
    private string? Compressed()
    {
        ulong? bytes;
        try
        {
            bytes = Platform.MemoryAgent.CompressedBytes();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
        const ulong mib = 1UL << 20, gib = 1UL << 30;
        return bytes switch
        {
            null => null,
            >= gib => $"Compressed memory now: {(bytes.Value / (double)gib).ToString("0.#", CultureInfo.InvariantCulture)} GB.",
            _ => $"Compressed memory now: {bytes.Value / mib} MB.",
        };
    }

    public override MemoryAgentSnapshot Capture(MemoryAgentOp op) => new(Platform.MemoryAgent.GetMemoryCompression());

    public override void Apply(MemoryAgentOp op) => Platform.MemoryAgent.SetMemoryCompression(op.MemoryCompression);

    public override void Restore(MemoryAgentOp op, MemoryAgentSnapshot snapshot) =>
        Platform.MemoryAgent.SetMemoryCompression(snapshot.MemoryCompression);
}
