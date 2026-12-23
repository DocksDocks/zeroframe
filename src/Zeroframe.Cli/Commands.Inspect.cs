using System.ComponentModel;
using System.Globalization;
using System.Text;
using System.Text.Json;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Storage;

namespace Zeroframe.Cli;

internal static partial class Commands
{
    private static int Status(CommandLine line, Session? session)
    {
        line.Allow();
        var s = SessionOrDefault(session);
        CliOutput.Out.WriteLine("Zeroframe");
        CliOutput.Out.WriteLine($"  Admin:      {(s.IsElevated ? "yes" : "no")}");
        try
        {
            CliOutput.Out.WriteLine($"  This PC:    {string.Join(", ", s.Platform.Facts.Order(StringComparer.Ordinal))}");
        }
        catch (UnauthorizedAccessException)
        {
            CliOutput.Out.WriteLine("  This PC:    hardware information unavailable (access denied)");
        }
        try
        {
            foreach (var d in s.ScanSources().Displays())
            {
                var hz = d.RefreshHz.ToString("0.00", CultureInfo.InvariantCulture);
                CliOutput.Out.WriteLine($"  Display:    {d.Name}, {d.Width}x{d.Height} at {hz} Hz over {d.Connection} (top rate {d.MaxRefreshHz} Hz)");
            }
        }
        catch (Win32Exception e)
        {
            CliOutput.Out.WriteLine($"  Display:    can't read ({e.Message})");
        }
        CliOutput.Out.WriteLine($"  Catalog:    {s.Catalog.Tweaks.Count} tweaks");
        if (!s.IsElevated)
        {
            CliOutput.Out.WriteLine("  Run as admin to see your saved selection and undo history.");
            return 0;
        }

        CliOutput.Out.WriteLine($"  Data:       {s.Database.FilePath} (schema {ZeroframeDatabase.SchemaVersion})");
        var (selection, source) = s.LoadSelection();
        PrintSelection(selection, source);
        var batches = new SqliteJournalStore(s.Database).List();
        var active = batches.Sum(b => b.Active);
        CliOutput.Out.WriteLine(batches.Count == 0
            ? "  History:    no changes yet"
            : $"  History:    {batches.Count} batches, {active} changes in effect, latest {batches[0].Id}");
        return 0;
    }

    private static int List(CommandLine line, Session? session)
    {
        line.Allow("tier", "category");
        var tier = line.Value("tier") is { } t
            ? Enum.TryParse<Tier>(t, ignoreCase: true, out var parsed) ? parsed : throw new UsageException($"Unknown tier \"{t}\".")
            : (Tier?)null;
        var category = line.Value("category");
        var s = SessionOrDefault(session);

        var (selection, source) = s.LoadSelection();
        var chosen = SelectionResolver.Resolve(s.Catalog, selection).Tweaks.Select(x => x.Id).ToHashSet(StringComparer.Ordinal);
        var tweaks = s.Catalog.Tweaks
            .Where(x => tier is null || x.Tier == tier)
            .Where(x => category is null || x.Category.Equals(category, StringComparison.OrdinalIgnoreCase))
            .ToList();
        if (tweaks.Count == 0)
            throw new UsageException("No tweaks match.");

        foreach (var group in tweaks.GroupBy(x => x.Category))
        {
            CliOutput.Out.WriteLine(group.Key);
            foreach (var x in group)
            {
                var mark = chosen.Contains(x.Id) ? "*" : " ";
                CliOutput.Out.WriteLine($"  {mark} {x.Id,-42} {Lower(x.Tier),-9}{Lower(x.Evidence),-13}{x.Title}");
            }
        }
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine($"* = in your selection ({source}). Details: zeroframe show <id>");
        return 0;
    }

    private static int Show(CommandLine line, Session? session)
    {
        line.Allow();
        line.ExpectPositional(1, "show <id>");
        var s = SessionOrDefault(session);
        var tweak = Find(s.Catalog, line.Positional[0]);
        var report = s.ReadEngine().Evaluate(tweak);

        CliOutput.Out.WriteLine($"{tweak.Id}: {tweak.Title}");
        CliOutput.Out.WriteLine($"  {tweak.Description}");
        CliOutput.Out.WriteLine($"  Tier {Lower(tweak.Tier)}, evidence {Lower(tweak.Evidence)}, Vanguard {Lower(tweak.Vanguard)}, scope {Lower(tweak.Scope)}"
            + (tweak.RequiresReboot ? ", needs a restart" : ""));
        if (tweak.Profiles.Length > 0)
            CliOutput.Out.WriteLine($"  Profiles: {string.Join(", ", tweak.Profiles)}");
        if (tweak.AppliesWhen.Length > 0)
            CliOutput.Out.WriteLine($"  Applies when: {string.Join(", ", tweak.AppliesWhen)}");
        if (tweak.DependsOn.Length > 0)
            CliOutput.Out.WriteLine($"  Depends on: {string.Join(", ", tweak.DependsOn)}");
        if (tweak.AskInSetup)
            CliOutput.Out.WriteLine($"  Setup asks first. You lose: {tweak.Loses}");
        CliOutput.Out.WriteLine($"  Evidence: {tweak.EvidenceNote}");
        CliOutput.Out.WriteLine($"  Undo: {tweak.UndoNote}");
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine($"State: {StateText(report.State)}" + (report.Reason is null ? "" : $" ({report.Reason})"));
        foreach (var op in report.Ops)
        {
            var e = op.Evaluation;
            CliOutput.Out.WriteLine($"  [{Lower(e.Status)}] {op.Description}");
            if (e.Status is OpStatus.Pending or OpStatus.Satisfied)
                CliOutput.Out.WriteLine($"      now {e.Current}, target {e.Target}");
            if (e.Note is not null)
                CliOutput.Out.WriteLine($"      {e.Note}");
        }
        IReadOnlyList<LeftInEffect> leftovers = [];
        if (s.IsElevated)
        {
            leftovers = Leftovers(s, s.LoadSelection().Selection, out var unreadable);
            PrintUnreadable(unreadable);
        }
        if (leftovers.FirstOrDefault(l => l.TweakId == tweak.Id) is { } left)
        {
            if (!left.Selected)
                CliOutput.Out.WriteLine($"Zeroframe's changes are still in effect, but {(left.NoLongerApplies ? "this tweak no longer applies to this PC" : "your selection no longer includes this tweak")}. To undo them: zeroframe revert --all --tweak {tweak.Id}");
            else
            {
                var one = left.Changes.Count == 1;
                CliOutput.Out.WriteLine($"Still in effect from an earlier version of this tweak, which no longer makes {(one ? "this change" : "these changes")}:");
                foreach (var e in left.Changes)
                    CliOutput.Out.WriteLine($"  {e.Description}");
                CliOutput.Out.WriteLine($"  To undo {(one ? "it" : "them")}: zeroframe revert --all --tweak {tweak.Id}, then zeroframe setup to make the current changes again.");
            }
            PrintFailedUndo(left, "  ");
        }
        if (tweak.Sources.Length > 0)
        {
            CliOutput.Out.WriteLine();
            CliOutput.Out.WriteLine("Sources:");
            foreach (var src in tweak.Sources)
                CliOutput.Out.WriteLine($"  {src.Label}: {src.Url}");
        }
        return 0;
    }

    /// <summary>
    /// What scripts/undo-check.ps1 reads before and after an undo: every operation of the catalog and, as admin, those
    /// the undo journal holds in effect, which add the scan's fixes and what earlier versions of a tweak changed. Reads
    /// only; notes go to the error stream, so the output stays JSON.
    /// </summary>
    private static int Operations(CommandLine line, Session? session)
    {
        line.Allow();
        var s = SessionOrDefault(session);
        IReadOnlyList<AppliedTweak> inEffect = [];
        if (s.IsElevated)
        {
            inEffect = new SqliteJournalStore(s.Database).InEffect(out var unreadable);
            foreach (var id in unreadable)
                CliOutput.Error.WriteLine($"Can't read batch {id} of the undo journal: another Zeroframe version may have written it. Its changes aren't listed.");
        }
        else
        {
            CliOutput.Error.WriteLine("Only the catalog's changes: run as admin to add the ones your undo history holds.");
        }
        foreach (var jsonLine in JsonSerializer.Serialize(OperationRows(s.Catalog, inEffect), ZeroframeJson.Options).Split('\n'))
            CliOutput.Out.WriteLine(jsonLine.TrimEnd('\r'));
        return 0;
    }

    internal sealed record OperationRow(string Tweak, Operation Operation);

    /// <summary>The catalog's operations, then the journal's, each tweak's identical ones once.</summary>
    internal static IReadOnlyList<OperationRow> OperationRows(TweakCatalog catalog, IReadOnlyList<AppliedTweak> inEffect)
    {
        // By their JSON: a registry value read back from the journal never equals the catalog's JsonElement.
        var seen = new HashSet<string>(StringComparer.Ordinal);
        return catalog.Tweaks.SelectMany(t => t.Operations.Select(op => new OperationRow(t.Id, op)))
            .Concat(inEffect.SelectMany(t => t.Entries.Select(e => new OperationRow(t.TweakId, e.Operation))))
            .Where(row => seen.Add(row.Tweak + " " + JsonSerializer.Serialize(row.Operation, ZeroframeJson.Options)))
            .ToList();
    }

    private static int Drivers(CommandLine line, Session? session)
    {
        line.Allow();
        var s = SessionOrDefault(session);
        CliOutput.Out.WriteLine("Reading drivers...");
        var report = DriverAudit.Run(s.ScanSources());
        var loaded = report.Drivers.Where(d => d.Origin != DriverOrigin.Leftover && d.Driver.Running).ToList();
        var idle = report.Drivers.Where(d => d.Origin != DriverOrigin.Leftover && !d.Driver.Running).ToList();
        var leftovers = report.Drivers.Where(d => d.Origin == DriverOrigin.Leftover).ToList();

        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine($"Drivers that didn't come with Windows: {loaded.Count} loaded, {idle.Count} installed but not loaded, {leftovers.Count} left behind.");
        PrintDrivers("Loaded", loaded);
        PrintDrivers("Installed, not loaded (no matching device, or started on demand)", idle);
        PrintDrivers("Left behind", leftovers);

        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine("Filters on mouse, keyboard and USB devices");
        if (report.InputFilters.Count == 0)
            CliOutput.Out.WriteLine("  none from outside Windows");
        foreach (var f in report.InputFilters)
        {
            var state = f.Driver is null ? "its driver is missing, so the device can't start" : f.Driver.Driver.Running ? "loaded" : "not loaded";
            var company = f.Driver?.Driver.Company is { } c ? $" ({c})" : "";
            CliOutput.Out.WriteLine($"  {f.Filter.Service}{company}: {(f.Filter.Upper ? "upper" : "lower")} filter on {f.Filter.Device}, {state}");
        }

        PrintNetwork(s);
        PrintInterrupts(s);
        return 0;
    }

    private static void PrintNetwork(Session session)
    {
        CliOutput.Out.WriteLine();
        NetworkReport network;
        try
        {
            network = DriverAudit.Network(session.ScanSources());
        }
        catch (Exception e) when (e is UnauthorizedAccessException or InvalidOperationException or TimeoutException)
        {
            CliOutput.Out.WriteLine("Network filters and protocols");
            CliOutput.Out.WriteLine($"  can't read them: {e.Message}");
            return;
        }
        if (network.Adapter is not { } adapter)
        {
            CliOutput.Out.WriteLine("Network filters and protocols");
            CliOutput.Out.WriteLine("  no adapter carries internet traffic");
            return;
        }
        CliOutput.Out.WriteLine($"Network filters and protocols on {adapter.Name} ({adapter.Description}), which carries internet traffic");
        if (network.Bindings.Count == 0)
            CliOutput.Out.WriteLine("  none from outside Windows");
        foreach (var b in network.Bindings)
        {
            var kind = b.Binding.Kind == "Transport" ? "protocol" : b.Binding.Kind.ToLowerInvariant();
            var origin = b.Component is { Inf: { } inf } ? $", {inf}" : ", not among the installed components";
            CliOutput.Out.WriteLine($"  {b.Binding.DisplayName} ({b.Binding.ComponentId}, {kind}{origin}){(b.Binding.Enabled ? "" : ", turned off")}");
        }
    }

    private static void PrintInterrupts(Session session)
    {
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine("Interrupts of PCI devices");
        IReadOnlyList<AuditedInterrupt> devices;
        try
        {
            devices = InterruptAudit.Run(session.PciDevices().List());
        }
        catch (Exception e) when (e is UnauthorizedAccessException or InvalidOperationException)
        {
            CliOutput.Out.WriteLine($"  can't read them: {e.Message}");
            return;
        }
        var lineBased = devices.Count(a => a.Device.Lines.Length > 0);
        CliOutput.Out.WriteLine($"  {devices.Count(a => a.Device.Messages > 0)} use message-signaled interrupts (MSI), {lineBased} a line-based one.");
        foreach (var a in devices.Where(a => a.Device.Lines.Length > 0 || a.Device.Problem is not null || a.Status == MsiStatus.Switchable))
        {
            var now = a.Device.Lines.Length > 0 ? "line " + string.Join(",", a.Device.Lines) : a.Device.Messages > 0 ? "MSI" : "no interrupt";
            var shared = a.SharesLineWith.Count > 0 ? $", shared with {string.Join(", ", a.SharesLineWith)}" : "";
            CliOutput.Out.WriteLine($"  {a.Device.Name} ({now}{shared})");
            CliOutput.Out.WriteLine($"      {InterruptAudit.Verdict(a)}");
        }
        if (!devices.Any(a => a.Status == MsiStatus.Switchable))
            CliOutput.Out.WriteLine("  Nothing for Zeroframe to switch.");
        // The saved selection needs admin; it may leave the tweak out because a device stopped working with MSI.
        else if (!session.IsElevated)
            CliOutput.Out.WriteLine("  devices.msi-mode switches them. Run zeroframe drivers as admin to see whether your selection leaves it out.");
        // Left out, say after a device stopped working with MSI: including it again would switch that device again.
        else if (session.LoadSelection().Selection.Exclude.Contains("devices.msi-mode", StringComparer.Ordinal))
            CliOutput.Out.WriteLine("  devices.msi-mode is left out of your selection, so setup leaves them as they are.");
        else
        {
            CliOutput.Out.WriteLine("  To switch them: zeroframe setup --include devices.msi-mode, then restart. Not if one stopped working with MSI before.");
            CliOutput.Out.WriteLine("  Then run zeroframe drivers again: a device whose driver can't handle MSI shows up here as not working.");
        }
    }

    private static void PrintDrivers(string title, IReadOnlyList<AuditedDriver> drivers)
    {
        if (drivers.Count == 0)
            return;
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine(title);
        foreach (var a in drivers)
        {
            var d = a.Driver;
            var origin = a.Origin switch
            {
                DriverOrigin.Package => a.Why ?? "package " + string.Join(", ", d.Owners.Where(o => o.Installed).Select(o => o.Inf)),
                DriverOrigin.App => "installed by a program",
                _ => a.Why,
            };
            CliOutput.Out.WriteLine($"  {d.Name,-22} {d.Company ?? "no company name",-31} {d.Version ?? "",-16} {origin}");
            if (a.Known is { } known)
            {
                CliOutput.Out.WriteLine($"      ! {known.Issue}");
                CliOutput.Out.WriteLine($"      To fix: {known.FixFor(d)}");
                foreach (var s in known.Sources)
                    CliOutput.Out.WriteLine($"      Source: {s.Url}");
            }
            else if (a.Origin == DriverOrigin.Leftover)
            {
                CliOutput.Out.WriteLine(d.Owners.Any(o => o.Installed)
                    ? $"      Reinstall or uninstall the software it belongs to ({string.Join(", ", d.Owners.Select(o => o.Inf))})."
                    : $"      To remove: in an admin terminal run sc.exe delete {d.Name}, then restart" + (d.FileExists ? $" and delete {d.File}." : "."));
            }
        }
    }

    /// <summary>
    /// "zeroframe nvidia": the NVIDIA driver settings that change latency, frame times and what a player sees, from one read
    /// of the driver settings database, which changes nothing and needs no admin rights. With --nip, it also saves the
    /// customized profiles as an NVIDIA Profile Inspector file.
    /// </summary>
    private static int Nvidia(CommandLine line, Session? session)
    {
        line.Allow("nip", "yes");
        line.ExpectPositional(0, "nvidia [--nip <file> [--yes]]");
        // As export-profile does, it refuses an existing file before it reads anything.
        var nip = line.Value("nip") is { } file ? NewFile(file, line) : null;
        var s = SessionOrDefault(session);
        CliOutput.Out.WriteLine("Reading the NVIDIA driver settings (nothing changes)...");
        var nvidia = s.Nvidia;
        if (!nvidia.IsAvailable())
        {
            CliOutput.Out.WriteLine("No NVIDIA driver answered on this PC.");
            if (nip is not null)
                CliOutput.Out.WriteLine(NothingToSave(nip));
            return 0;
        }

        var snapshot = NvidiaAudit.Read(nvidia, customized: true);
        // The services are a side note of the report: when this account cannot read their list, as when a policy refuses it,
        // they are unknown, and the report and the file go on.
        IReadOnlyList<ServiceInfo> services = [];
        string? servicesUnread = null;
        try
        {
            services = s.ScanSources().Services();
        }
        catch (Exception e) when (e is InvalidOperationException or Win32Exception or UnauthorizedAccessException)
        {
            servicesUnread = e.Message;
        }
        var report = NvidiaAudit.Report(snapshot, s.Platform.Facts, services, s.Catalog.Tweaks,
            EngineEvaluation(s.ReadEngine(readJournal: false), s.Catalog.Tweaks));
        // Names and text values from the driver and from Windows stay on their line and send the terminal no command.
        foreach (var text in NvidiaLines(report, servicesUnread))
            CliOutput.Out.WriteLine(NvidiaAudit.Printable(text));
        if (nip is not null)
            SaveNip(NvidiaNip.From(snapshot.Customized), nip, overwrite: line.Has("yes"));
        return 0;
    }

    /// <summary>
    /// The state of an operation of a catalog tweak, as the engine evaluates it for plan: the guardrails, then the handler,
    /// and a read that fails gives Unknown with the reason. Memoizes each tweak's evaluation so multi-operation tweaks are
    /// evaluated once.
    /// </summary>
    private static Func<NvidiaSettingOp, OpEvaluation> EngineEvaluation(TweakEngine engine, IReadOnlyList<Tweak> tweaks)
    {
        var reports = new Dictionary<string, TweakReport>(StringComparer.Ordinal);
        var entries = tweaks
            .SelectMany(t => t.Operations.OfType<NvidiaSettingOp>().Select(o => (Op: o, Tweak: t)))
            .ToList();
        return op =>
        {
            var tweak = entries.First(e => ReferenceEquals(e.Op, op)).Tweak;
            if (!reports.TryGetValue(tweak.Id, out var report))
                reports[tweak.Id] = report = engine.Evaluate(tweak);
            return report.Ops.First(o => ReferenceEquals(o.Operation, op)).Evaluation;
        };
    }

    /// <summary>
    /// The NVIDIA report as the console shows it: the driver line, then each section, whose heading comes before its values.
    /// The verify flows look for the driver line and for the headings that start "Global profile" and "Game".
    /// </summary>
    /// <param name="servicesUnread">Why the list of services could not be read; null when it was read.</param>
    private static List<string> NvidiaLines(NvidiaReport report, string? servicesUnread)
    {
        var lines = new List<string>
        {
            "",
            report.DriverVersion is { } version ? $"NVIDIA driver {version}" : "NVIDIA driver (the driver does not give its version)",
            $"  G-SYNC on the fastest display: {report.Gsync}",
        };
        if (servicesUnread is not null)
        {
            lines.Add($"  NVIDIA services that this account can see: unknown ({servicesUnread})");
        }
        else if (report.Services.Count == 0)
        {
            lines.Add("  NVIDIA services that this account can see: none");
        }
        else
        {
            lines.Add("  NVIDIA services that this account can see:");
            lines.AddRange(report.Services.Select(s => $"    {s.DisplayName} ({s.Name}): {s.Start}"));
        }

        lines.Add("");
        lines.Add($"Global profile: {report.Global.Name}" + (report.Base is null ? "" : " (a global preset)"));
        AddValues(lines, report.Global, "  ");
        if (report.Base is { } baseProfile)
        {
            lines.Add("");
            lines.Add($"Base profile under the global preset: {baseProfile.Name}");
            AddValues(lines, baseProfile, "  ");
        }

        foreach (var game in report.Games)
        {
            lines.Add("");
            lines.Add($"Game: {game.Game.Name} ({game.Game.Program})");
            AddGameProfile(lines, game);
            // A value that the chain of a candidate profile gives is the game's only when the driver applies that profile.
            lines.Add(game.Profile is { Candidate: true }
                ? "  Settings that matter in a competitive game, if the driver applies the candidate profile:"
                : "  Settings that matter in a competitive game:");
            foreach (var key in game.KeySettings)
            {
                lines.Add($"    {key.Setting}: {EffectiveText(key.Effective, game)}");
                foreach (var tweak in key.Tweaks)
                {
                    lines.Add($"      Zeroframe tweak {tweak.Tweak.Id} sets {tweak.Sets}: {tweak.StateText}");
                    if (tweak.Step is { } step)
                        lines.Add($"        First: {step}");
                    if (tweak.Reason is { } reason)
                        lines.Add($"        {reason}");
                }
            }
        }

        // Each game has the same settings, with the same pages, so each page shows one time.
        if (report.Games is [var first, ..])
        {
            var keys = first.KeySettings;
            lines.Add("");
            lines.Add("NVIDIA pages on these settings");
            foreach (var page in keys.SelectMany(k => k.Links.Select(link => (Link: link, k.Setting))).GroupBy(p => p.Link))
            {
                var settings = page.Select(p => p.Setting).ToList();
                lines.Add($"  {page.Key.Label}, for {(settings.Count == keys.Count ? "each setting" : string.Join(", ", settings))}");
                lines.Add($"    {page.Key.Url}");
            }
        }

        lines.Add("");
        lines.Add("Other profiles with user values");
        if (report.Others.Count == 0)
            lines.Add("  none");
        foreach (var other in report.Others)
        {
            lines.Add($"  {other.Name}");
            AddValues(lines, other, "    ");
        }

        lines.Add("");
        lines.Add("Shader cache problems");
        if (report.Problems.Count == 0)
            lines.Add("  none");
        foreach (var profile in report.Problems)
        {
            lines.Add(profile.Role switch
            {
                NvidiaProfileRole.Global => $"  The global profile \"{profile.Profile}\"",
                NvidiaProfileRole.Base => $"  The base profile \"{profile.Profile}\", under the global preset",
                _ => $"  The profile \"{profile.Profile}\" of {string.Join(", ", profile.Games.Select(g => g.Name))}",
            });
            foreach (var value in profile.Problems)
            {
                lines.Add($"    {value.Setting} = {value.ValueText}" + (value.DefaultText is { } fallback ? $" (driver default: {fallback})" : ""));
                lines.Add($"      {value.Why}");
            }
            if (profile.Statement is { } statement)
                lines.Add($"    {statement}");
        }
        return lines;
    }

    private static void AddValues(List<string> lines, NvidiaProfileValues profile, string indent)
    {
        if (profile.Values.Count == 0)
            lines.Add($"{indent}no user values");
        lines.AddRange(profile.Values.Select(v => $"{indent}{v.Setting} = {v.Value}"));
    }

    /// <summary>The profile that the driver applies to the game, as far as the database establishes it, and its user values.</summary>
    private static void AddGameProfile(List<string> lines, NvidiaGame game)
    {
        var program = game.Game.Program;
        if (game.Lookup is NvidiaLookup.Unlisted)
        {
            lines.Add($"  No profile lists {program}, so the global profile applies.");
            return;
        }
        if (game.Profile is { Candidate: false } established)
        {
            lines.Add($"  Profile: {established.Name}");
            AddValues(lines, established, "    ");
            return;
        }
        // The program entries do not establish a profile: a candidate, or none.
        lines.Add(game.Profile is { } candidate
            ? $"  Candidate profile: {candidate.Name}. The database does not establish that the driver applies it to {program}."
            : $"  The database gives no profile for {program}.");
        foreach (var binding in game.Lookup.Bindings)
            lines.Add($"    Entry in \"{binding.ProfileName}\": {binding.Program.Name}" + (binding.Program.Simple ? "" : ", with a condition"));
        if (game.Profile is { } values)
            AddValues(lines, values, "    ");
    }

    /// <summary>The value that the driver applies to the game, and the profile that supplies it.</summary>
    private static string EffectiveText(NvidiaEffectiveValue? value, NvidiaGame game)
    {
        if (value is null)
            return game.Lookup is NvidiaLookup.Ambiguous
                ? "unknown (the database gives no profile for the game)"
                : "unknown (no profile stores it, and the driver does not know the setting)";
        var kind = value.UserValue ? "a user value" : "the NVIDIA value";
        return value.Source switch
        {
            NvidiaSettingSource.Default => $"{value.Value} (the driver default)",
            NvidiaSettingSource.Profile => $"{value.Value} ({kind} in the {(game.Profile is { Candidate: true } ? "candidate profile" : "profile")} \"{value.Profile}\")",
            NvidiaSettingSource.Global => $"{value.Value} ({kind} in the global profile \"{value.Profile}\")",
            _ => $"{value.Value} ({kind} in the base profile \"{value.Profile}\")",
        };
    }

    /// <summary>Saves the customized profiles as an NVIDIA Profile Inspector file, or says why it saves nothing.</summary>
    /// <param name="overwrite">--yes: the file replaces an existing one. Without it, the save refuses a file that came after the check.</param>
    private static void SaveNip(NvidiaNip nip, string path, bool overwrite)
    {
        CliOutput.Out.WriteLine();
        CliOutput.Out.WriteLine("NVIDIA Profile Inspector file");
        if (nip.LeftOut.Count > 0)
        {
            CliOutput.Out.WriteLine("  The file does not hold these profiles, because it cannot hold all of their data:");
            foreach (var left in nip.LeftOut)
                CliOutput.Out.WriteLine($"    {NvidiaAudit.Printable(left.Profile)}: {NvidiaAudit.Printable(left.Reason)}");
        }
        if (nip.Saved.Count == 0)
        {
            if (nip.LeftOut.Count == 0)
                CliOutput.Out.WriteLine("  No profile has a user value, and a user added no profile or program.");
            CliOutput.Out.WriteLine("  " + NothingToSave(path));
            return;
        }

        SaveFile(path, nip.Content(), overwrite);
        CliOutput.Out.WriteLine($"  Saved {path} with {(nip.Saved.Count == 1 ? "1 profile" : $"{nip.Saved.Count} profiles")}:");
        foreach (var profile in nip.Saved)
            CliOutput.Out.WriteLine($"    {NvidiaAudit.Printable(profile.Name)}");
        if (nip.DropsFriendlyNames)
            CliOutput.Out.WriteLine("  The file does not keep the friendly names of programs. A friendly name is only a label: it does not change the program that the driver finds.");
        CliOutput.Out.WriteLine("  The result of an import depends on NVIDIA Profile Inspector and on the driver that gets the file. Examples:");
        CliOutput.Out.WriteLine("    A program that the profile lists already keeps its own find file.");
        CliOutput.Out.WriteLine("    A value that is the same as the NVIDIA value comes back as the NVIDIA value.");
        CliOutput.Out.WriteLine("    The driver skips a setting that it does not know.");
    }

    private static string NothingToSave(string path) => $"There is nothing to save, so Zeroframe did not write {path}.";

    /// <summary>
    /// "zeroframe &lt;id&gt;": the game's settings report, or with "capture" and "diff" the keys its settings files change.
    /// </summary>
    /// <param name="root">The game's settings folder in the profile of the account the CLI runs as; tests pass their own.</param>
    /// <param name="session">Its capture file is the account's the CLI runs as; tests pass their own.</param>
    private static int Game(CommandLine line, IGameModule game, GameSettings settings, string root, Session? session)
    {
        line.Allow("account");
        var report = settings.Report;
        var command = $"zeroframe {game.Id}";

        // As another account, the settings and the capture are that account's, so each command names whose they are.
        switch (line.Positional)
        {
            case []:
                var account = line.Value("account");
                var active = SessionOrDefault(session);
                IReadOnlyList<string> lines;
                try
                {
                    lines = report.Lines(root, account, active.Platform.Facts, active.Catalog, active.OtherAccount);
                }
                catch (UnknownAccountException e)
                {
                    throw new UsageException(e.Message);
                }
                foreach (var text in lines)
                    CliOutput.Out.WriteLine(text);
                return 0;
            case ["capture"]:
            {
                var s = SessionOrDefault(session);
                var capturePath = s.CaptureFile(game);
                var capture = report.Capture(root);
                if (capture.Files.Count == 0)
                    throw new UsageException(report.NoSettings(s.OtherAccount, $"{command} capture"));
                if (s.OtherAccount is { } capturedAs)
                    CliOutput.Out.WriteLine(capturedAs.GameSettingsHeading(game.Name));
                Directory.CreateDirectory(Path.GetDirectoryName(capturePath)!);
                File.WriteAllText(capturePath, JsonSerializer.Serialize(capture, ZeroframeJson.Options));
                CliOutput.Out.WriteLine($"Saved {capture.Files.Count} settings files.");
                CliOutput.Out.WriteLine(report.AfterCapture($"{command} diff"));
                return 0;
            }
            case ["diff"]:
            {
                var s = SessionOrDefault(session);
                var capturePath = s.CaptureFile(game);
                if (s.OtherAccount is { } diffedAs)
                    CliOutput.Out.WriteLine(diffedAs.GameSettingsHeading(game.Name));
                if (!File.Exists(capturePath))
                    throw new UsageException($"Run \"{command} capture\" first.");
                var before = JsonSerializer.Deserialize<GameCapture>(File.ReadAllText(capturePath), ZeroframeJson.Options)
                    ?? throw new UsageException($"{capturePath} is empty. Run \"{command} capture\" again.");
                var changes = GameCapture.Diff(before, report.Capture(root));
                var since = before.Taken.ToLocalTime().ToString("yyyy-MM-dd HH:mm", CultureInfo.InvariantCulture);
                CliOutput.Out.WriteLine(changes.Count == 0 ? $"No changes since {since}." : $"{changes.Count} changes since {since}:");
                foreach (var group in changes.GroupBy(c => c.File))
                {
                    CliOutput.Out.WriteLine(group.Key);
                    foreach (var c in group)
                        CliOutput.Out.WriteLine($"  {c.Entry}: {c.Before ?? "(none)"} -> {c.After ?? "(removed)"}");
                }
                return 0;
            }
            default:
                throw new UsageException($"Usage: {command} [capture|diff] [--account <id>]");
        }
    }

    private static int Checklist(CommandLine line, Session? session)
    {
        line.Allow("html", "done", "undone");
        var html = line.Value("html");
        var marking = line.Values("done").Count + line.Values("undone").Count > 0;
        var s = SessionOrDefault(session);
        if (marking)
            s.RequireAdmin();
        // The marks live in the admin-only database.
        var saved = s.IsElevated ? s.Settings.Get<string[]>(SettingsStore.ChecklistKey) : null;
        var done = new HashSet<string>(saved ?? [], StringComparer.Ordinal);

        CliOutput.Out.WriteLine("Reading the PC (nothing changes)...");
        // As another account, Setup leaves the user's own settings out, and the game settings here aren't the player's.
        var report = new ChecklistBuilder(s.Platform, s.ChecklistSources(), ChecklistCatalog.LoadEmbedded(),
            s.GameSettingsFolders) { OtherAccount = s.OtherAccount }.Build(done);
        if (marking)
        {
            var ids = report.Items.Select(i => i.Id).ToHashSet(StringComparer.Ordinal);
            if (line.Values("done").FirstOrDefault(id => !ids.Contains(id)) is { } unknown)
                throw new UsageException($"No checklist item \"{unknown}\". The ids are in brackets in zeroframe checklist, and on every item of its --html page.");
            // A saved mark can go even when its item isn't in this run, such as a VALORANT one without the game's settings.
            if (line.Values("undone").FirstOrDefault(id => !done.Contains(id)) is { } unmarked)
                throw new UsageException($"\"{unmarked}\" isn't marked done.");
            done.UnionWith(line.Values("done"));
            done.ExceptWith(line.Values("undone"));
            s.Settings.Set(SettingsStore.ChecklistKey, done.Order(StringComparer.Ordinal).ToArray());
            report = report with { Items = report.Items.Select(i => i with { Done = done.Contains(i.Id) }).ToList() };
        }

        foreach (var text in ChecklistLines(report, Environment.MachineName, s.IsElevated))
            CliOutput.Out.WriteLine(text);
        if (html is not null)
        {
            var path = Path.GetFullPath(html);
            SaveFile(path, Encoding.UTF8.GetBytes(ChecklistHtml.Render(report, Environment.MachineName)), overwrite: true);
            CliOutput.Out.WriteLine($"Saved {path}.");
        }
        else
        {
            CliOutput.Out.WriteLine("Steps, menu paths and sources for every item: zeroframe checklist --html checklist.html");
        }
        return 0;
    }

    /// <summary>The checklist as the console shows it, from its heading to the port history.</summary>
    internal static IReadOnlyList<string> ChecklistLines(ChecklistReport report, string machine, bool elevated)
    {
        var lines = new List<string>();
        var counts = report.Counts;
        var accounts = string.Concat(report.Games.Select(g => $", {g.Name} account {g.Account}"));
        lines.Add("");
        lines.Add($"Checklist for {machine}, {report.Taken:yyyy-MM-dd HH:mm}{accounts}");
        if (report.Items.Count == 0)
            lines.Add("No supported checks returned a result.");
        else
            lines.Add($"  {counts.ToChange} to change{(counts.Optional > 0 ? $" (and {counts.Optional} optional)" : "")}, {counts.Fine} fine or done");
        if (counts.Disputed > 0)
            lines.Add($"  {counts.Disputed} marked done, but the check still found a value to change");
        static string Label(ChecklistItem item) => item.Optional ? item.Title + " (optional)" : item.Title;
        var width = report.Items.Count == 0 ? 0 : report.Items.Max(i => Label(i).Length) + 2;
        foreach (var section in report.Items.GroupBy(i => i.Section))
        {
            lines.Add("");
            lines.Add(ChecklistHtml.SectionTitle(section.Key, report.Games));
            foreach (var item in section)
            {
                var mark = item switch
                {
                    { Done: true, Status: ChecklistStatus.Action } => "done!",
                    { Done: true } => "done",
                    { Status: ChecklistStatus.Ok } => "ok",
                    _ => "!",
                };
                lines.Add($"  {mark,-6}{Label(item).PadRight(width)}{item.Detected}".TrimEnd());
                if (item is { Done: false, Status: ChecklistStatus.Ok })
                    continue;
                // Done rows keep their id, so the mark can be taken back with --undone.
                if (item.Done)
                {
                    if (item.Status == ChecklistStatus.Action)
                        lines.Add("          Marked done, but the check still found the value above.");
                    lines.Add($"          [{item.Id}]");
                    continue;
                }
                if (item.Note is not null)
                    lines.Add($"          {item.Note}");
                if (item.Status == ChecklistStatus.Action)
                    for (var i = 0; i < item.Steps.Count; i++)
                        lines.Add($"          {i + 1}. {item.Steps[i]}");
                lines.Add($"          [{item.Id}]");
            }
        }

        lines.Add("");
        if (report.Items.Count > 0)
        {
            lines.Add("! The check found something to change or review: the note under it says what and when.");
            if (counts.Disputed > 0)
                lines.Add("done! You marked it done, but the check still found a value to change.");
            lines.Add(elevated
                ? "Mark a checklist item: zeroframe checklist --done <id>,<id>"
                : "Run as admin to see and change what you marked done (zeroframe checklist --done <id>).");
        }
        lines.Add("");
        lines.Add("Port exhaustion history");
        if (report.PortHistory is { } history)
        {
            lines.Add($"  {history.RecentCount} in the last 7 days; {history.MonthCount} in the last 30 days.");
            if (history.Latest is { } latest)
                lines.Add($"  Latest event: {latest.ToLocalTime():yyyy-MM-dd HH:mm zzz}.");
        }
        else
        {
            lines.Add("  The Windows event log is unavailable.");
        }
        return lines;
    }
}
