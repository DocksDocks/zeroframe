using Zeroframe.Core.Catalog;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Sessions;
using Zeroframe.Core.Storage;
using Zeroframe.Host.Contract;

namespace Zeroframe.Host;

internal sealed partial class HostMethods
{
    private static PlanItem Item(Tweak t, PackagePreview? package) => new(t.Id, t.Title, t.Category, t.RequiresReboot, package);

    private async Task<PlanPreview> PreviewPlan(TweakIdsParams p, CancellationToken cancellationToken)
    {
        var resolved = ResolvePicks(p.TweakIds);
        // Windows' names for the other app packages come with the evaluation, and so do the drivers the devices run now, so
        // only a plan with one of them waits for it.
        var reports = resolved.Tweaks.Any(t => AppPackages.Package(t.Id) is not null || Installs.Any(t))
            ? await Reports(cancellationToken)
            : FreshReports();
        var packages = await Packages(resolved.Tweaks.Select(t => reports?.GetValueOrDefault(t.Id)).OfType<TweakReport>(), cancellationToken);
        var items = resolved.Tweaks.Select(t => Item(reports?.GetValueOrDefault(t.Id)?.Tweak ?? t, packages.GetValueOrDefault(t.Id))).ToList();
        // As setup's preview does: only a plan that turns Memory integrity on, rather than finding it on, reads the drivers.
        var integrity = resolved.Tweaks.FirstOrDefault(t => t.Id == DriverAudit.MemoryIntegrityTweak);
        (IReadOnlyList<MemoryIntegrityBlocker> blockers, string? blockerWarning) = ([], null);
        if (integrity is not null)
        {
            if (reports?.GetValueOrDefault(integrity.Id) is { } integrityReport)
            {
                if (integrityReport.HasWork)
                    (blockers, blockerWarning) = await Run(MemoryIntegrityBlockers, cancellationToken: cancellationToken);
            }
            else
            {
                (blockers, blockerWarning) = await Run(() => ReadEngine().Evaluate(integrity).HasWork ? MemoryIntegrityBlockers() : ([], null),
                    cancellationToken: cancellationToken);
            }
        }
        return new PlanPreview(items, resolved.Tweaks.Any(t => t.RequiresReboot), resolved.AddedDependencies,
            blockerWarning is null ? [] : [blockerWarning], blockers);
    }

    private async Task<ApplyStarted> ApplyPlan(PlanApplyParams p)
    {
        RequireAdmin();
        var resolved = ResolvePicks(p.TweakIds);
        BeginChange();
        LeaseHold? hold = null;
        Selection? previous;
        SelectionEdit? edit;
        try
        {
            // Before the selection is saved: a refused run changes nothing.
            hold = await Run(() => Hold(() => LeaseHold.Apply(Database, LeaseHolder, resolved.Tweaks, _services.Time)));
            // What the run applies joins the saved selection, as setup --include does: otherwise setup would list it as left
            // over. That includes dependencies the selection left out, which would otherwise make it refuse the picks, and,
            // as selecting an app does (ChooseIds), the tweaks that leaving one of them out left out.
            // The batch keeps what joined, so undoing the whole run takes it back out. App picks joined already: the Apps
            // screen saves one when it's ticked, before its run, so the batch keeps those too.
            (previous, edit) = await Run(() =>
            {
                var saved = SavedSelection();
                var current = saved ?? new Selection();
                var ids = AppPackages.IdComparer;
                var chosen = SelectionResolver.Resolve(Catalog, current).Tweaks.Select(t => t.Id).ToHashSet(ids);
                var added = resolved.Tweaks.Select(t => t.Id).Where(id => !chosen.Contains(id)).ToList();
                added.AddRange(SelectionEditor.Back(current, added));
                var updated = SelectionEditor.Modify(current, Catalog, added, []);
                Resolve(updated);
                SaveSelection(updated);
                var apps = p.TweakIds.Where(id => current.Include.Contains(id, ids) && Find(id).Category == "apps");
                string[] included = [.. added.Except(current.Include, ids).Union(apps, ids)];
                string[] unexcluded = [.. added.Intersect(current.Exclude, ids)];
                var joined = included.Length + unexcluded.Length == 0 ? null : new SelectionEdit(included, unexcluded);
                return (saved, joined);
            });
        }
        catch
        {
            hold?.Dispose();
            EndChange();
            throw;
        }
        // A run the restore point stopped changed nothing, so neither does it change what setup applies.
        return StartApply(hold, resolved.Tweaks, new RunRequest("plan.apply", p.Items, TweakIds: p.TweakIds), p.SkipRestorePoint, allowInstalls: true, edit,
            aborted: () =>
        {
            if (previous is null)
                Settings.Remove(SettingsStore.SelectionKey);
            else
                SaveSelection(previous);
        });
    }

    private async Task<SetupPreview> PreviewSetup(CancellationToken cancellationToken)
    {
        var (selection, warning) = await Task.Run(LoadSelection, cancellationToken);
        var resolved = Resolve(selection);
        var reports = await Reports(cancellationToken);
        var (fixes, unlisted) = await Run(() =>
        {
            var platform = _services.Platform();
            var engine = new TweakEngine(platform, ReadOnlyJournal.Instance, time: _services.Time, catalog: Catalog);
            return (SelectionResolver.SetupFixes(Catalog, selection, resolved, ScanFixes(platform)).Select(engine.Evaluate).ToList(),
                // Picked app packages the evaluation didn't list, such as one removed since.
                resolved.Tweaks.Where(t => !reports.ContainsKey(t.Id)).ToDictionary(t => t.Id, engine.Evaluate, StringComparer.Ordinal));
        }, cancellationToken: cancellationToken);
        var chosen = resolved.Tweaks.Select(t => reports.GetValueOrDefault(t.Id) ?? unlisted[t.Id]).ToList();
        var pending = chosen.Where(r => r.HasWork).Concat(fixes.Where(r => r.HasWork)).ToList();
        var (blockers, blockerWarning) = pending.Any(r => r.Tweak.Id == DriverAudit.MemoryIntegrityTweak)
            ? await Run(MemoryIntegrityBlockers, cancellationToken: cancellationToken)
            : ([], null);
        var packages = await Packages(pending, cancellationToken);
        // Without admin the saved selection can't be read, so what it answers isn't known; nor could an answer be saved.
        // A feature this PC doesn't have isn't worth a question.
        var choices = !_services.Elevated ? [] : SelectionResolver.Unanswered(Catalog, selection)
            .Select(t => reports[t.Id])
            .Where(r => r.State != TweakState.NotApplicable)
            .Select(r => new SetupChoice(r.Tweak.Id, r.Tweak.Title, r.Tweak.Category, r.Tweak.Loses!, r.State, r.Tweak.SuggestRemove))
            .ToList();
        return new SetupPreview(
            pending.Select(r => Item(r.Tweak, packages.GetValueOrDefault(r.Tweak.Id))).ToList(),
            pending.Any(r => r.Tweak.RequiresReboot),
            resolved.AddedDependencies,
            pending.Sum(r => r.Pending.Count()),
            chosen.Count(r => r.State == TweakState.Applied),
            chosen.Count(r => r.State == TweakState.NotApplicable),
            chosen.Where(r => r.State == TweakState.Unknown).Select(r => new UnknownTweak(r.Tweak.Id, r.Tweak.Title, r.StateReason)).ToList(),
            [.. resolved.Warnings, .. resolved.LeftOut.Select(left => LeftOutWarning(left, reports)), .. blockerWarning is null ? Array.Empty<string>() : [blockerWarning], .. warning is null ? Array.Empty<string>() : [warning]],
            choices,
            blockers);
    }

    private async Task<ApplyStarted> ApplySetup(SetupApplyParams p)
    {
        RequireAdmin();
        BeginChange();
        IReadOnlyList<Tweak> tweaks;
        LeaseHold hold;
        try
        {
            // The scan runs now, as scan.fix does, so its fixes are made for what the PC has now. They join the same
            // batch: one restore point, one undo.
            (tweaks, hold) = await Run<(IReadOnlyList<Tweak>, LeaseHold)>(() =>
            {
                var selection = SavedSelection() ?? new Selection();
                var resolved = Resolve(selection);
                IReadOnlyList<Tweak> all = [.. resolved.Tweaks, .. SelectionResolver.SetupFixes(Catalog, selection, resolved, ScanFixes(_services.Platform()))];
                return (all, Hold(() => LeaseHold.Apply(Database, LeaseHolder, all, _services.Time)));
            });
        }
        catch
        {
            EndChange();
            throw;
        }
        return StartApply(hold, tweaks, new RunRequest("setup.apply", p.Items), p.SkipRestorePoint, allowInstalls: true, newUsers: p.NewUsers);
    }

    private async Task<ApplyStarted> FixFindings(ScanFixParams p)
    {
        RequireAdmin();
        RequireIds(p.FindingIds, "Pick at least one finding.");
        BeginChange();
        IReadOnlyList<Tweak> fixes;
        LeaseHold hold;
        try
        {
            // Scan again: the fixes are made for what the PC has now.
            (fixes, hold) = await Run<(IReadOnlyList<Tweak>, LeaseHold)>(() =>
            {
                var findings = new Scanner(_services.Platform(), _services.ScanSources()).Run().Findings;
                List<Tweak> chosen = [.. p.FindingIds.Distinct(StringComparer.OrdinalIgnoreCase).Select(id =>
                    findings.FirstOrDefault(f => f.Id.Equals(id, StringComparison.OrdinalIgnoreCase)) switch
                    {
                        null => throw new RpcException("notFound", $"\"{id}\" isn't found on this PC any more. Scan again."),
                        { Fix: null } f => throw new RpcException("invalidParams", $"{f.Title} has no automatic fix: follow its steps."),
                        var f => f.Fix,
                    })];
                return (chosen, Hold(() => LeaseHold.Apply(Database, LeaseHolder, chosen, _services.Time)));
            });
        }
        catch
        {
            EndChange();
            throw;
        }
        return StartApply(hold, fixes, new RunRequest("scan.fix", p.Items, FindingIds: p.FindingIds), p.SkipRestorePoint, allowInstalls: false);
    }

    /// <summary>What started a run, which changes.status hands back.</summary>
    /// <param name="Items">The page's rows for the run; null lists the tweaks it applies.</param>
    /// <param name="TweakIds">plan.apply's picks.</param>
    /// <param name="FindingIds">scan.fix's findings.</param>
    private sealed record RunRequest(string Method, IReadOnlyList<PlanItem>? Items, IReadOnlyList<string>? TweakIds = null,
        IReadOnlyList<string>? FindingIds = null);

    /// <summary>A run's start and the events it sent so far. Read and written under <see cref="_statusGate"/>.</summary>
    private sealed class RunRecord(RunStatus start)
    {
        public bool RestorePoint { get; set; }

        public List<ApplyProgress> Progress { get; } = [];

        public ApplyFinished? Finished { get; set; }

        public RunStatus Status() => start with { RestorePoint = RestorePoint, Progress = [.. Progress], Finished = Finished };
    }

    /// <summary>The last run and undo, answered at once: never behind the change lane, which the run it reports holds.</summary>
    private ChangeStatus Status()
    {
        lock (_statusGate)
            return new ChangeStatus(_run?.Status(), _undo);
    }

    /// <summary>
    /// Starts the run and returns its id at once; progress and the end arrive as events, and changes.status reports them
    /// from now on. Needs the change lane and the change lease, which it ends and releases.
    /// </summary>
    /// <param name="allowInstalls">
    /// The user confirmed a plan or setup that lists the driver installs, so they may run (<see cref="ApplyOptions.AllowInstalls"/>).
    /// </param>
    /// <param name="selection">What the run added to the saved selection, kept with its batch.</param>
    /// <param name="aborted">Runs in the change lane when the restore point stopped the run before anything changed.</param>
    /// <param name="newUsers">Also make user tweaks' registry changes for accounts created later.</param>
    private ApplyStarted StartApply(LeaseHold hold, IReadOnlyList<Tweak> tweaks, RunRequest request, bool skipRestorePoint, bool allowInstalls,
        SelectionEdit? selection = null, Action? aborted = null, bool newUsers = false)
    {
        var batchId = TweakEngine.NewBatchId(_services.Time);
        // Before the reply, so a read right after it finds the run. The last undo goes, as the page that starts a run puts it
        // away: a page that loads again would take it as this run's.
        var run = new RunRecord(new RunStatus(request.Method, batchId, request.TweakIds ?? [], request.FindingIds ?? [], newUsers, skipRestorePoint,
            request.Items ?? [.. tweaks.Select(t => Item(t, null))], false, [], null));
        lock (_statusGate)
        {
            _run = run;
            _undo = null;
        }
        _ = Task.Run(async () =>
        {
            ApplyFinished finished;
            try
            {
                var (result, explorer) = await Run(() =>
                {
                    var platform = _services.Platform();
                    var engine = ChangeEngine(platform, hold.Journal(new SqliteJournalStore(Database)));
                    var applied = engine.Apply(tweaks, new ApplyOptions
                    {
                        BatchId = batchId,
                        RunKind = request.Method switch
                        {
                            "plan.apply" => ChangeRunKind.Apply,
                            "setup.apply" => ChangeRunKind.Setup,
                            "scan.fix" => ChangeRunKind.ScanFix,
                            _ => throw new InvalidOperationException("Unknown apply run kind."),
                        },
                        CreateRestorePoint = !skipRestorePoint,
                        Selection = selection,
                        Progress = new Reporter(step => Publish(step, hold, run)),
                        NewUsers = newUsers,
                        AllowInstalls = allowInstalls,
                    });
                    if (applied.Aborted)
                        aborted?.Invoke();
                    // Still in the run, so no other change starts while Explorer comes back.
                    return (applied, applied.RestartExplorer ? ExplorerRestart.Run(platform) : null);
                });
                // When every change was rolled back, or kept on purpose by the rollback, there is nothing to undo.
                finished = new ApplyFinished(batchId, result.Tweaks.Any(t => t.Changed > t.Kept.Count), result.RestorePointError, result.RebootNeeded, null, explorer,
                    [.. result.Recheck.Select(id => Catalog.Find(id)?.Title ?? id)]);
            }
            catch (Exception e)
            {
                // Out of memory too: nothing awaits this task, and the app goes on, so the run must still end for the page.
                finished = new ApplyFinished(batchId, Journaled(batchId), null, false, RpcDispatcher.ErrorOf(e).Message, null, []);
            }
            finally
            {
                // Also when the run dies: a hold left behind renews the lease, and every other Zeroframe change, for good.
                hold.Dispose();
                EndChange();
            }
            lock (_statusGate)
                run.Finished = finished;
            _publish(RpcContract.ApplyFinishedEvent, finished);
        });
        return new ApplyStarted(batchId);
    }

    /// <summary>The batch holds changes History lists, so there is something to undo.</summary>
    private bool Journaled(string batchId)
    {
        try
        {
            return new SqliteJournalStore(Database).List().Any(b => b.Id == batchId && b.Entries > 0);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return false;
        }
    }

    /// <param name="hold">Names what a game session holds of a skipped tweak.</param>
    /// <param name="run">Keeps each event for changes.status before it goes out, so a page may find an event in the status and
    /// then get it too, in either order.</param>
    private void Publish(ApplyStep step, LeaseHold hold, RunRecord run)
    {
        switch (step)
        {
            case RestorePointStep r:
                lock (_statusGate)
                    run.RestorePoint = true;
                _publish(RpcContract.ApplyRestorePointEvent, new ApplyRestorePoint(r.BatchId));
                break;
            case TweakStep s:
                var t = s with { Message = hold.Explain(s.TweakId, s.Message) };
                var message = t.Status switch
                {
                    TweakStepStatus.Failed when t.Changed > 0 =>
                        $"{t.Message} {(t.Changed == 1 ? "1 change" : $"{t.Changed} changes")} couldn't be undone; undo the batch in History to retry.",
                    // A message on a finished tweak says what it didn't make for new accounts.
                    TweakStepStatus.Done when t.RebootNeeded =>
                        t.Message is null ? "Takes effect after a restart." : $"Takes effect after a restart. {t.Message}",
                    _ => t.Message,
                };
                var progress = new ApplyProgress(t.BatchId, t.Index, t.Total, t.TweakId, t.Status, message);
                lock (_statusGate)
                    run.Progress.Add(progress);
                _publish(RpcContract.ApplyProgressEvent, progress);
                break;
        }
    }

    /// <summary>Reports on the applying thread, so events keep their order.</summary>
    private sealed class Reporter(Action<ApplyStep> report) : IProgress<ApplyStep>
    {
        public void Report(ApplyStep value) => report(value);
    }

    /// <summary>The drivers Memory integrity may keep from loading; when they can't be read, a warning saying so instead.</summary>
    private (IReadOnlyList<MemoryIntegrityBlocker> Blockers, string? Warning) MemoryIntegrityBlockers()
    {
        try
        {
            return (DriverAudit.MemoryIntegrityBlockers(_services.ScanSources()), null);
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return ([], $"Couldn't check which drivers Memory integrity may block: {e.Message}");
        }
    }

    /// <summary>
    /// Defaults the selection leaves out, by title, and the screen that brings them back: Apps for an app, else Optimize.
    /// Optimize locks a tweak that's applied, but offers to add it to setup (tweaks.select). One it can do neither with,
    /// such as one it can't read, leaves a default that needs it to apply, which brings it along as a dependency. Worded
    /// like the UI's LeftOutNotice: "bring them back" could read as reinstalling a removed app.
    /// </summary>
    private static string LeftOutWarning(LeftOutDefaults left, IReadOnlyDictionary<string, TweakReport> reports)
    {
        // What Optimize lets the user switch on: no apps, and only tweaks with changes left.
        bool Switchable(Tweak t) => t.Category != "apps" && reports[t.Id].State is TweakState.NotApplied or TweakState.Partial;
        var step = left.Need.Category == "apps" ? $"select {left.Need.Title} on the Apps screen"
            : Switchable(left.Need) ? $"apply {left.Need.Title} from Optimize"
            : reports[left.Need.Id].State == TweakState.Applied ? $"add {left.Need.Title} to setup from Optimize"
            : left.Tweaks.FirstOrDefault(Switchable) is { } dependent ? $"apply {dependent.Title} from Optimize"
            : null;
        return step is null ? left.Reason : $"{left.Reason} To have setup apply {left.All}, {step}.";
    }
}
