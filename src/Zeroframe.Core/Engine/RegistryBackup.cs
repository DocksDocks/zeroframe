using System.Text;
using System.Text.Json;
using Zeroframe.Core.Engine.Handlers;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine;

/// <summary>
/// A readable copy of the registry values a batch of the user's own tweaks replaced, in Registry Editor's format
/// (<see cref="RegFile"/>), in the batch's admin-only folder (<see cref="IRegistryBackups"/>): for the user to read, or to
/// import by hand when the undo history or the restore point is gone. Zeroframe never imports it: undo runs from the journal
/// only. The values are read after the restore point and before the batch's first change, and kept in memory; the file is
/// written once, when the run is over, with the prior value of each write still in effect (<see cref="RegistryWrites"/>):
/// each target a change wrote and no rollback put back, whatever became of the change, and nothing for a target it never
/// wrote. The file exists only after a run ends: after an interrupted run, undo uses the journal and Windows' restore point.
/// Once nothing of the batch is in effect it goes, unless it holds what undo can't put back exactly (<see cref="Unresolved"/>),
/// whose only record it is: then it stays, cut down to that. A game session's batch and the pause test's get none: they run
/// unattended, without a restore point, and undo themselves.
/// <para>
/// Values are read through the platform, not exported with reg.exe, and only the ones each change writes or deletes:
/// registry and flag changes, Settings page visibility, the DirectX settings string, a service's start type when the change
/// sets it, the MSISupported value of the devices msiMode switches, a network adapter property's value in the adapter's
/// driver key, the Run and RunOnce values a OneDrive uninstall deletes, and the Windows Update pause dates. Changes Windows
/// stores itself behind an API (power plans, display modes, firewall and QoS rules, Defender exclusions, tasks, features,
/// device power, the pointer) aren't registry values Zeroframe writes.
/// </para>
/// <para>
/// No line deletes a key: an import would delete what anything else put in it since. A value the batch makes is written
/// <c>"name"=-</c> in its key, so an import deletes that value alone; each key the batch makes, an app removal's
/// Deprovisioned markers too, gets a note to delete it by hand if nothing else uses it, while it is there when the run
/// ends: an undo that deletes the value may leave its key, which isn't empty or can't be deleted.
/// </para>
/// </summary>
public static class RegistryBackup
{
    /// <summary>The file in the batch's folder: the only one Zeroframe writes there, and the only one it deletes.</summary>
    public const string FileName = "registry-before.reg";

    /// <summary>
    /// Where the file names the Default user's hive under HKEY_USERS, and says to load it before an import. Not a name
    /// Zeroframe loads it as (<c>Zeroframe.DefaultUser.*</c>), so Zeroframe never unloads it from under the user.
    /// </summary>
    public const string DefaultUserMount = "ZeroframeDefaultUser";

    /// <summary>
    /// The comment at the top of each block of lines undo can't put back exactly: a change that failed, whose rollback left
    /// them, or a write no undo restores as it was (<see cref="RegistryWrites.Inexact"/>). The file is then their only
    /// record, so it outlives a full undo (<see cref="AfterUndo"/>). The line under it names the change and the write
    /// (<see cref="ChangePrefix"/>).
    /// </summary>
    public const string Unresolved = "Undo can't put this back exactly; this file keeps it.";

    /// <summary>
    /// Starts the comment under <see cref="Unresolved"/> that names, in JSON, the change and the write a marked block is for
    /// (<see cref="BlockChange"/>): Registry Editor skips it as a comment, and an undo reads it to take out the block once it
    /// puts that write back.
    /// </summary>
    private const string ChangePrefix = "; Zeroframe change: ";

    private static readonly string Mark = "; " + Unresolved;

    /// <summary>The change, by tweak id and operation index, and the write, by target, a marked block is for.</summary>
    internal sealed record BlockChange(string Tweak, int Op, string Target);

    /// <summary>
    /// The file after an undo of the batch: without the marked blocks (<see cref="Unresolved"/>) whose write the undo put
    /// back exactly, and after a full undo without the unmarked ones too, which are what it put back: an import of those
    /// would overwrite what happened since with what was there before. A marked note about a change as a whole stays while
    /// one of the change's marked writes does; a marked block whose change can't be read stays. Null when no block is left.
    /// </summary>
    /// <param name="putBack">Whether this undo put a change's write back exactly, by tweak id, operation index and target.</param>
    /// <param name="full">The undo left nothing of the batch in effect.</param>
    public static byte[]? AfterUndo(byte[] file, Func<string, int, string, bool> putBack, bool full)
    {
        // The version line, the header and each block, a blank line before each; the last ends with the file's blank line.
        var parts = Encoding.Unicode.GetString(file.AsSpan(Encoding.Unicode.Preamble.Length)).Split(RegFile.NewLine + RegFile.NewLine);
        var blocks = parts.Skip(2).Where(block => block.Length > 0).Select(block => (Text: block, Change: ChangeOf(block))).ToList();
        var keepIndex = new bool[blocks.Count];
        var keptChanges = new HashSet<(string Tweak, int Op)>();
        for (var i = 0; i < blocks.Count; i++)
        {
            var keep = blocks[i].Change switch
            {
                null => !full,
                { Target: RegistryWrites.Any } => false,
                { Op: < 0 } => true,
                var c => !putBack(c.Tweak, c.Op, c.Target),
            };
            if (keep)
            {
                keepIndex[i] = true;
                if (blocks[i].Change is { } c)
                    keptChanges.Add((c.Tweak, c.Op));
            }
        }
        var kept = new List<(string Text, BlockChange? Change)>(blocks.Count);
        for (var i = 0; i < blocks.Count; i++)
        {
            if (keepIndex[i] || blocks[i].Change is { Target: RegistryWrites.Any } note && keptChanges.Contains((note.Tweak, note.Op)))
                kept.Add(blocks[i]);
        }
        if (kept.Count == 0)
            return null;
        string[] text = [.. parts.Take(2), .. kept.Select(b => b.Text), ""];
        return RegFile.Encode(string.Join(RegFile.NewLine + RegFile.NewLine, text));
    }

    /// <summary>A marked block's change; one whose change can't be read has an operation index of -1. Null for an unmarked block.</summary>
    private static BlockChange? ChangeOf(string block)
    {
        var lines = block.Split(RegFile.NewLine);
        var at = Array.IndexOf(lines, Mark);
        if (at < 0)
            return null;
        try
        {
            if (at + 1 < lines.Length && lines[at + 1].StartsWith(ChangePrefix, StringComparison.Ordinal)
                && JsonSerializer.Deserialize<BlockChange>(lines[at + 1][ChangePrefix.Length..]) is { Tweak: not null, Target: not null } change)
                return change;
        }
        catch (JsonException)
        {
        }
        return new BlockChange("", -1, "");
    }

    /// <summary>
    /// What the pending changes of these tweaks are about to replace, read now. A value that can't be read is left out with a
    /// note saying so, as is the Default user's when its profile can't be loaded: the run reads it only while it holds the
    /// profile loaded (<see cref="IRegistry.Hold"/>).
    /// </summary>
    public static Snapshot Read(IEnumerable<TweakReport> reports, PlatformContext platform)
    {
        var changes = new List<Change>();
        foreach (var report in reports)
        {
            foreach (var op in report.Pending)
                changes.Add(new Change(report.Tweak, op.Index, new Reader(platform).Read(op.Operation)));
        }
        return new Snapshot(changes);
    }

    /// <summary>The file for the pending changes of these tweaks, read now; null when none of them is in the registry.</summary>
    public static string? Text(string batchId, IEnumerable<TweakReport> reports, PlatformContext platform) => Read(reports, platform).Text(batchId);

    /// <summary>What one change replaces, by the tweak and its operation's index, as the journal names the change.</summary>
    internal sealed record Change(Tweak Tweak, int OpIndex, IReadOnlyList<Line> Lines);

    /// <summary>What a change of the run wrote and took back (<see cref="RegistryWrites"/>), once the run is over.</summary>
    /// <param name="Applied">
    /// Its journal entry says it was made whole and is in effect; false when it failed and was rolled back, whatever of it
    /// the rollback left.
    /// </param>
    public sealed record ChangeWrites(RegistryWrites Writes, bool Applied);

    /// <param name="Target">The write it is for, as the change's handler names it (<see cref="RegistryWrites"/>).</param>
    internal abstract record Line(string Target);

    /// <summary>A value as it was; null when it was absent, which the change makes.</summary>
    internal sealed record ValueLine(string Target, string Key, string Name, RegValue? Data) : Line(Target);

    /// <summary>
    /// A key the change makes, which an import must not delete: the file only names it, while <paramref name="IsThere"/>
    /// says it is, read when the file is written; one that can't be read keeps its note.
    /// </summary>
    internal sealed record MadeKey(string Target, string Key, Func<bool> IsThere) : Line(Target);

    internal sealed record NoteLine(string Target, string Text) : Line(Target);

    /// <summary>What the changes of a run replace, read before the first of them, to write as a file.</summary>
    public sealed class Snapshot
    {
        private static readonly string DefaultUserRoot = RegFile.KeyPath(RegHive.DefaultUser, "") + @"\";
        private static readonly string CurrentUserRoot = RegFile.KeyPath(RegHive.HKCU, "") + @"\";

        private readonly IReadOnlyList<Change> _changes;

        internal Snapshot(IReadOnlyList<Change> changes) => _changes = changes;

        /// <summary>
        /// The file: a tweak's heading before its first line, each key with its values, notes above the key they name, a blank
        /// line between blocks. A value, a key made or a note is written once, for the first change that has it. Null when no
        /// change has a line.
        /// </summary>
        /// <param name="changes">
        /// What each change, by tweak id and operation index, wrote and took back: after the run, the file holds the lines of
        /// the writes still in effect, and the keys a written target made that are there. A target a change never wrote, or
        /// whose write a rollback put back, kept its value, and an import must not overwrite what happened to it since. Lines
        /// undo can't put back exactly, a rolled-back change's or an inexact write's, are in blocks of their own, one write's
        /// each and its keys' apart (<see cref="RegistryWrites.KeysOf"/>), which start with their tweak's heading, the mark
        /// (<see cref="Unresolved"/>) and the change, so each stands alone after an undo takes out the rest
        /// (<see cref="AfterUndo"/>). Null to write every line.
        /// </param>
        public string? Text(string batchId, Func<string, int, ChangeWrites?>? changes = null)
        {
            var blocks = new List<List<string>>();
            var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var comments = new List<string>();
            List<string>? open = null;
            string? openKey = null;
            string heading = "";
            BlockChange? marked = null;
            Tweak? tweak = null;
            bool currentUser = false, defaultUser = false;
            // A marked line begins its block, or joins pending notes, under the heading, the mark and its change.
            List<string> Begin(List<string> pending) =>
                marked is { } c && !pending.Contains(Mark) ? [heading, Mark, ChangePrefix + JsonSerializer.Serialize(c)] : pending;
            foreach (var (change, line) in _changes.SelectMany(c => c.Lines.Select(l => (c, l))))
            {
                var state = changes?.Invoke(change.Tweak.Id, change.OpIndex);
                if (changes is not null && !(state is { Writes: var w }
                    && (line is MadeKey key ? w.Written(key.Target) && IsThere(key) : w.InEffect(line.Target))))
                    continue;
                if (!seen.Add(line switch { ValueLine v => $"value {v.Key}|{v.Name}", MadeKey m => $"made {m.Key}", _ => $"note {((NoteLine)line).Text}" }))
                    continue;
                if (!ReferenceEquals(tweak, change.Tweak))
                {
                    // The last tweak's notes that no key followed.
                    if (comments.Count > 0)
                        blocks.Add([.. comments]);
                    heading = $"; {change.Tweak.Id}: {change.Tweak.Title}";
                    comments = [heading];
                    (tweak, open, openKey, marked) = (change.Tweak, null, null, null);
                }
                var unresolved = state is not null && (!state.Applied || (line is ValueLine && state.Writes.IsInexact(line.Target)));
                // The keys a write made are a block of their own: an undo can put the value back and fail deleting them.
                var block = unresolved
                    ? new BlockChange(change.Tweak.Id, change.OpIndex, line is MadeKey ? RegistryWrites.KeysOf(line.Target) : line.Target)
                    : null;
                if (block != marked)
                {
                    // What is pending beyond the heading belongs to the write before; what follows starts under the heading.
                    if (comments.Count > 0 && !(comments.Count == 1 && comments[0] == heading))
                        blocks.Add([.. comments]);
                    comments = [heading];
                    open = null;
                    marked = block;
                }
                switch (line)
                {
                    case ValueLine value:
                        if (open is null || comments.Count > 0 || !string.Equals(openKey, value.Key, StringComparison.OrdinalIgnoreCase))
                        {
                            open = [.. Begin(comments), RegFile.Key(value.Key)];
                            comments = [];
                            openKey = value.Key;
                            blocks.Add(open);
                        }
                        open.Add(RegFile.Value(value.Name, value.Data));
                        currentUser |= value.Key.StartsWith(CurrentUserRoot, StringComparison.OrdinalIgnoreCase);
                        defaultUser |= value.Key.StartsWith(DefaultUserRoot, StringComparison.OrdinalIgnoreCase);
                        break;
                    case MadeKey made:
                        comments = Begin(comments);
                        comments.Add($"; Zeroframe created {made.Key}; delete it by hand if nothing else uses it.");
                        open = null;
                        break;
                    case NoteLine note:
                        comments = Begin(comments);
                        comments.Add("; " + note.Text);
                        open = null;
                        break;
                }
            }
            if (comments.Count > 0)
                blocks.Add(comments);
            if (blocks.Count == 0)
                return null;

            var text = new StringBuilder();
            void Append(string line) => text.Append(line).Append(RegFile.NewLine);
            Append(RegFile.Version);
            Append("");
            foreach (var line in Header(batchId, currentUser, defaultUser))
                Append("; " + line);
            foreach (var block in blocks)
            {
                Append("");
                foreach (var line in block)
                    Append(line);
            }
            // Microsoft's article: a blank line at the bottom of the file.
            Append("");
            return text.ToString();
        }

        /// <summary>Whether a key the change made is there now; one that can't be read keeps its note.</summary>
        private static bool IsThere(MadeKey made)
        {
            try
            {
                return made.IsThere();
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                return true;
            }
        }

        private static IEnumerable<string> Header(string batchId, bool currentUser, bool defaultUser)
        {
            yield return $"Zeroframe batch {batchId}: the registry values its changes replaced, as they were before the first one.";
            yield return "Zeroframe never imports this file: its undo runs from the undo history (zeroframe revert, or History in the app).";
            yield return "Import it by hand, in Registry Editor or with reg import, only when that history and the restore point are gone.";
            yield return "\"name\"=- deletes a value that wasn't there. The file deletes no key: one Zeroframe created that is still there is named";
            yield return "in a note, to delete by hand if nothing else uses it, and importing a [key] line makes that key again if it is gone.";
            yield return "Each value Zeroframe wrote and hasn't put back is here, also when its change failed partway or its undo failed;";
            yield return "one it never wrote, or put back, isn't. The undo history has every change. Zeroframe deletes this file after a full";
            yield return "undo, unless a block's note says undo can't put it back exactly: a rollback left it, or undo writes a default in its";
            yield return "place. This file is its only record, so it stays, cut down to those blocks; an undo that puts one back takes it out.";
            if (currentUser)
                yield return "HKEY_CURRENT_USER is the account Zeroframe ran as: import those lines signed in as that account.";
            if (defaultUser)
            {
                yield return $@"HKEY_USERS\{DefaultUserMount} is the Default user's profile, which new accounts copy. In an admin terminal, load it";
                yield return $@"there first: reg load HKU\{DefaultUserMount} C:\Users\Default\NTUSER.DAT (its folder may differ on this PC),";
                yield return $@"import, then unload it: reg unload HKU\{DefaultUserMount}";
            }
            yield return "What a .reg file can't hold, so importing it differs from Zeroframe's undo:";
            yield return "  - who may read or change a key: its permissions and owner;";
            yield return "  - undo's checks: undo deletes the keys it made once they are empty, puts back only what a change edited in a";
            yield return "    value other settings share (a flag change's bits, a Settings page or DirectX setting in its list), and leaves";
            yield return "    a value that is no longer Zeroframe's, such as one a new driver wrote; an import writes each whole value back";
            yield return "    and deletes no key;";
            yield return "  - a value of a type Zeroframe doesn't read as such (anything but DWORD, QWORD, string, expandable string,";
            yield return "    multi-string and binary) is written as binary data, which an import stores as REG_BINARY;";
            yield return "  - anything but registry values: a service's running state, apps, scheduled tasks, power plans, files and";
            yield return "    devices. A service's start type takes effect at the next restart of Windows, and";
            yield return "    a network adapter's property when the adapter restarts.";
        }
    }

    /// <summary>What a change does to a value, and so what of it the file holds.</summary>
    private enum Effect
    {
        /// <summary>Sets it, making its key and the missing keys above it: one absent is <c>"name"=-</c>, and each key made is noted.</summary>
        Sets,
        /// <summary>Only deletes it: one absent, or in a missing key, is one the change doesn't touch, so it isn't in the file.</summary>
        Deletes,
        /// <summary>Sets it only where it is absent, and leaves one that is there as it is, so only an absent one is in the file.</summary>
        SetsWhereAbsent,
        /// <summary>Sets it in a key Windows makes, never Zeroframe (a driver's): a missing key gets a note, never one as Zeroframe's.</summary>
        SetsInWindowsKey,
        /// <summary>Sets one that is always there (a service's start type): one absent gets a note, never <c>"name"=-</c>.</summary>
        SetsExisting,
    }

    /// <summary>Reads what one change replaces.</summary>
    private sealed class Reader(PlatformContext platform)
    {
        /// <summary>Where the driver keys DEVPKEY_Device_Driver names are.</summary>
        private const string DriverClasses = @"SYSTEM\CurrentControlSet\Control\Class";

        private readonly List<Line> _lines = [];

        /// <summary>The write the next lines are for: the change's only one, or a target of a handler that names its writes.</summary>
        private string _target = RegistryWrites.Whole;

        public IReadOnlyList<Line> Read(Operation op)
        {
            // A handler that names its writes (IReportsRegistryWrites): a note about the change as a whole goes with any of them.
            if (op is MsiModeOp or NetAdapterPropertyOp or OneDriveUninstallOp or AppxRemoveOp or UpdatePauseOp)
                _target = RegistryWrites.Any;
            switch (op)
            {
                case RegistryOp r:
                    Value(r.Hive, r.Path, r.Name, r.Delete ? Effect.Deletes : Effect.Sets);
                    break;
                case RegistryFlagsOp f:
                    Value(f.Hive, f.Path, f.Name);
                    break;
                case SettingsPageVisibilityOp:
                    Value(RegHive.HKLM, SettingsPageVisibilityHandler.KeyPath, SettingsPageVisibilityHandler.ValueName);
                    break;
                case DirectXGlobalSettingOp:
                    Value(RegHive.HKCU, DirectXGlobalSettingHandler.KeyPath, DirectXGlobalSettingHandler.ValueName);
                    break;
                case ServiceOp s:
                    Service(s);
                    break;
                case MsiModeOp:
                    Msi();
                    break;
                case NetAdapterPropertyOp n:
                    Adapters(n);
                    break;
                case OneDriveUninstallOp:
                    foreach (var key in new[] { OneDriveHandler.RunKey, OneDriveHandler.RunOnceKey })
                    {
                        _target = key;
                        Value(RegHive.HKCU, key, OneDriveHandler.SetupValue, Effect.Deletes);
                    }
                    break;
                case AppxRemoveOp a:
                    Markers(a);
                    break;
                case UpdatePauseOp u:
                    foreach (var name in UpdatePauseHandler.Values(u))
                    {
                        _target = name;
                        Value(RegHive.HKLM, UpdatePauseHandler.PolicyKey, name, Effect.SetsWhereAbsent);
                    }
                    break;
            }
            return _lines;
        }

        private void Value(RegHive hive, string path, string name, Effect effect = Effect.Sets)
        {
            var key = RegFile.KeyPath(hive, path);
            RegValue? value;
            bool keyExists;
            try
            {
                value = platform.Registry.Get(hive, path, name);
                keyExists = value is not null || platform.Registry.KeyExists(hive, path);
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                Note(hive == RegHive.DefaultUser
                    ? $"Not in this file: the Default user's {path} {Shown(name)}: its profile couldn't be loaded ({Reason(e)})."
                    : $"Not in this file: {key} {Shown(name)}, which couldn't be read ({Reason(e)}).");
                return;
            }
            // Untouched by this change: left to a later change of the batch that does touch it.
            if ((value is null && effect == Effect.Deletes) || (value is not null && effect == Effect.SetsWhereAbsent))
                return;
            if (value is not null || (keyExists && effect != Effect.SetsExisting))
                _lines.Add(new ValueLine(_target, key, name, value));
            else if (effect == Effect.SetsExisting)
                Note($"Not in this file: {key} {Shown(name)}, which couldn't be read.");
            else if (effect == Effect.SetsInWindowsKey)
                Note($"Not in this file: {key} {Shown(name)}: the key isn't there.");
            else if (Made(hive, path, $"{key} {Shown(name)}"))
                _lines.Add(new ValueLine(_target, key, name, null));
        }

        /// <summary>
        /// Notes each key of the path the change makes, from the highest missing one down, and returns true; never a key
        /// directly under a hive's root, which Windows makes: one that reads as missing gets a note, and false.
        /// </summary>
        /// <param name="what">What the note names when the keys can't be noted: the value, or the key itself.</param>
        private bool Made(RegHive hive, string path, string what)
        {
            string missing;
            try
            {
                missing = FirstMissing(hive, path);
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                Note($"Not in this file: {what}, whose key couldn't be read ({Reason(e)}).");
                return false;
            }
            if (!missing.Contains('\\', StringComparison.Ordinal))
            {
                Note($"Not in this file: {what}: {RegFile.KeyPath(hive, missing)} isn't there, and a key at the top of a hive is never deleted.");
                return false;
            }
            for (var made = missing; ;)
            {
                var key = made;
                _lines.Add(new MadeKey(_target, RegFile.KeyPath(hive, key), () => platform.Registry.KeyExists(hive, key)));
                if (made.Length == path.Length)
                    return true;
                var next = path.IndexOf('\\', made.Length + 1);
                made = next < 0 ? path : path[..next];
            }
        }

        /// <summary>
        /// A service's start type, and whether an automatic start is delayed, which ChangeServiceConfig2 writes with it
        /// (WindowsServices.SetStart): only when the change sets the start type, not when it only stops the service.
        /// </summary>
        private void Service(ServiceOp op)
        {
            ServiceState? state;
            try
            {
                state = platform.Services.Get(op.Name);
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                Note($"Not in this file: the start type of service {op.Name}, which couldn't be read ({Reason(e)}).");
                return;
            }
            // Not installed: the change fails before it writes anything.
            if (state is null || !ServiceHandler.SetsStart(state, op.Start))
                return;
            Value(RegHive.HKLM, ServiceRegistry.Key(op.Name), ServiceRegistry.StartValue, Effect.SetsExisting);
            if (op.Start is ServiceStart.Automatic or ServiceStart.AutomaticDelayed)
                Value(RegHive.HKLM, ServiceRegistry.Key(op.Name), ServiceRegistry.DelayedValue);
        }

        /// <summary>
        /// The adapters whose value the change sets: Set-NetAdapterAdvancedProperty writes it, by its keyword, in the
        /// adapter's driver key, where Windows' standardized INF keywords are; an unset one is the driver's default.
        /// </summary>
        private void Adapters(NetAdapterPropertyOp op)
        {
            List<NetAdapterProperty> adapters;
            try
            {
                adapters = [.. NetAdapterPropertyHandler.Changed(platform.NetAdapters, op)];
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                Note($"Not in this file: the {op.Keyword} property of the network adapters, which couldn't be read ({Reason(e)}).");
                return;
            }
            foreach (var adapter in adapters)
            {
                _target = adapter.Adapter;
                if (adapter.DriverKey is { } driver)
                    Value(RegHive.HKLM, $@"{DriverClasses}\{driver}", op.Keyword, Effect.SetsInWindowsKey);
                else
                    Note($"Not in this file: the {op.Keyword} property of {adapter.Adapter}, whose driver key Windows doesn't name.");
            }
        }

        /// <summary>
        /// The Deprovisioned markers an app's removal makes, which keep a feature update from bringing the app back: each one
        /// missing is noted with the missing keys above it, as Apply makes them all; one there already stays as it is. A
        /// marker holds no value, so the file has no line an import would act on.
        /// </summary>
        private void Markers(AppxRemoveOp op)
        {
            List<string> missing;
            try
            {
                missing = [.. AppxRemoveHandler.MarkerKeys(platform.Appx, op.Name).Where(m => !platform.Registry.KeyExists(RegHive.HKLM, m))];
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                Note($"Not in this file: the Deprovisioned markers of {op.Name}, which couldn't be read ({Reason(e)}).");
                return;
            }
            foreach (var marker in missing)
            {
                _target = marker;
                Made(RegHive.HKLM, marker, RegFile.KeyPath(RegHive.HKLM, marker));
            }
        }

        /// <summary>
        /// The devices msiMode switches have no MSISupported value: it is written <c>"MSISupported"=-</c> in its key, and the
        /// keys the switch makes are noted, from the highest one missing, which the device's reported level names
        /// (HardwareKey: Device Parameters is there and Interrupt Management isn't; InterruptManagement: only
        /// MessageSignaledInterruptProperties is missing). Read as the platform reads them (<see cref="IPciDevices"/>),
        /// through the hardware key, which is never a hive's top key.
        /// </summary>
        private void Msi()
        {
            List<PciDevice> devices;
            try
            {
                devices = MsiModeHandler.Targets(platform.PciDevices);
            }
            catch (Exception e) when (e is not OutOfMemoryException)
            {
                Note($"Not in this file: the MSI setting of the devices msiMode switches, which couldn't be read ({Reason(e)}).");
                return;
            }
            foreach (var device in devices)
            {
                _target = device.InstanceId;
                var id = device.InstanceId;
                // Microsoft's "Enabling Message-Signaled Interrupts in the Registry": the device's hardware key is its Device Parameters key.
                var management = $@"{RegFile.KeyPath(RegHive.HKLM, @"SYSTEM\CurrentControlSet\Enum")}\{id}\Device Parameters\Interrupt Management";
                var properties = $@"{management}\MessageSignaledInterruptProperties";
                if (device.Keys == MsiKeys.HardwareKey)
                    _lines.Add(new MadeKey(_target, management, () => platform.PciDevices.GetMsiKeys(id) >= MsiKeys.InterruptManagement));
                if (device.Keys is MsiKeys.HardwareKey or MsiKeys.InterruptManagement)
                    _lines.Add(new MadeKey(_target, properties, () => platform.PciDevices.GetMsiKeys(id) == MsiKeys.Properties));
                if (device.Keys is MsiKeys.HardwareKey or MsiKeys.InterruptManagement or MsiKeys.Properties)
                    _lines.Add(new ValueLine(_target, properties, "MSISupported", device.MsiSupported is { } value ? RegValue.Dword(value) : null));
            }
        }

        /// <summary>The highest key of the path that is missing, which applying the change makes along with the ones below it.</summary>
        private string FirstMissing(RegHive hive, string path)
        {
            var missing = path;
            for (var parent = Parent(path); parent.Length > 0 && !platform.Registry.KeyExists(hive, parent); parent = Parent(parent))
                missing = parent;
            return missing;
        }

        private static string Parent(string path) => path.LastIndexOf('\\') is var i and >= 0 ? path[..i] : "";

        private static string Shown(string name) => name.Length == 0 ? "(Default)" : $"\"{name}\"";

        private static string Reason(Exception e) => e.Message.TrimEnd('.');

        private void Note(string text) => _lines.Add(new NoteLine(_target, text));
    }
}
