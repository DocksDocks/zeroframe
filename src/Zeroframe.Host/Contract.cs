using System.Text.Json.Serialization;
using Zeroframe.Core.Catalog;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Engine;
using Zeroframe.Core.Model;
using Zeroframe.Core.Scan;

namespace Zeroframe.Host.Contract;

// The wire contract between the UI and this host: camelCase JSON written with ZeroframeJson, nulls included, so no field
// is ever missing. ui/src/bridge/contract.ts is generated from these records (TypeScriptContract), and a test fails when
// it is out of date. A constructor parameter with a default is optional in a request.

/// <summary>Optimize's tabs: a catalog profile without expert tweaks, or every expert tweak.</summary>
public enum ProfileId { Debloat, Competitive, Expert }

/// <param name="OtherAccount">Zeroframe runs as another account than the signed-in user's (<see cref="Zeroframe.Core.Engine.OtherAccount"/>):
/// what Overview says once, as the user's own settings are left out; null as usual.</param>
public sealed record SystemInfo(
    OsSummary Os,
    CpuSummary? Cpu,
    IReadOnlyList<GpuSummary> Gpus,
    int? RamGb,
    BoardSummary? Board,
    IReadOnlyList<DisplaySummary> Displays,
    VanguardReadiness Vanguard,
    bool Elevated,
    string? OtherAccount);

public sealed record OsSummary(string Caption, string? DisplayVersion, string? Build);

public sealed record CpuSummary(string Name, int Cores, int Threads);

public sealed record GpuSummary(string Name, string? Driver);

public sealed record BoardSummary(string Name, string? Bios);

/// <param name="RefreshHz">The exact rate, e.g. 239.757.</param>
/// <param name="Virtual">An indirect or software display, such as Parsec's.</param>
public sealed record DisplaySummary(string Name, int Width, int Height, double RefreshHz, bool Primary, bool Virtual);

/// <summary>What Vanguard checks; null where Windows couldn't say.</summary>
/// <param name="Hvci">Memory integrity runs now, not only configured.</param>
public sealed record VanguardReadiness(bool? Tpm, bool? SecureBoot, bool? Hvci, bool ServiceInstalled);

public sealed record TweaksListParams(ProfileId Profile);

/// <param name="LeftOut">The saved selection leaves it out, excluded or needing an excluded tweak, so setup doesn't apply it;
/// tweaks.select adds it back. False when the saved selection can't be read, as without admin.</param>
public sealed record TweakSummary(
    string Id,
    string Category,
    string Title,
    string Description,
    Evidence Evidence,
    Tier Tier,
    VanguardStatus Vanguard,
    TweakScope Scope,
    bool RequiresReboot,
    TweakState State,
    string? StateReason,
    IReadOnlyList<string> Profiles,
    bool LeftOut);

public sealed record IdParams(string Id);

/// <param name="Kind">The operation kind, e.g. "registry" or "appxRemove".</param>
/// <param name="Display">The engine's description of the change.</param>
/// <param name="Current">The live value; null unless the status is satisfied or pending.</param>
/// <param name="Target">Null unless the status is satisfied or pending.</param>
public sealed record TweakChange(string Kind, string Display, OpStatus Status, string? Current, string? Target, string? Note);

public sealed record TweakDetails(
    string Id,
    string Category,
    string Title,
    string Description,
    Evidence Evidence,
    Tier Tier,
    VanguardStatus Vanguard,
    TweakScope Scope,
    bool RequiresReboot,
    TweakState State,
    string? StateReason,
    IReadOnlyList<string> Profiles,
    IReadOnlyList<TweakChange> Changes,
    string EvidenceNote,
    string UndoNote,
    IReadOnlyList<Source> Sources,
    IReadOnlyList<string> DependsOn);

public sealed record TweakIdsParams(IReadOnlyList<string> TweakIds);

/// <param name="Package">What the tweak's pending driver install puts on the PC, which applying accepts; null for every
/// other tweak, and once the driver is in place.</param>
public sealed record PlanItem(string Id, string Title, string Category, bool RequiresReboot, PackagePreview? Package);

/// <param name="Items">The tweaks asked for and the ones they need, dependencies first.</param>
/// <param name="AddedDependencies">Ids of tweaks added because one asked for needs them.</param>
/// <param name="Warnings">E.g. that the drivers Memory integrity may block couldn't be read.</param>
/// <param name="MemoryIntegrityBlockers">When the plan turns Memory integrity on: installed drivers it may keep from loading
/// after the restart, known holes first, as in setup.preview. Empty otherwise.</param>
public sealed record PlanPreview(
    IReadOnlyList<PlanItem> Items,
    bool RebootRequired,
    IReadOnlyList<string> AddedDependencies,
    IReadOnlyList<string> Warnings,
    IReadOnlyList<MemoryIntegrityBlocker> MemoryIntegrityBlockers);

/// <param name="SkipRestorePoint">Apply without a restore point, after one failed.</param>
/// <param name="Items">The rows the page shows for the run, which changes.status hands back to a page that loads again; nothing
/// else reads them. Null lists the tweaks the run applies.</param>
public sealed record PlanApplyParams(IReadOnlyList<string> TweakIds, bool SkipRestorePoint = false, IReadOnlyList<PlanItem>? Items = null);

/// <param name="NewUsers">Also make the selection's per-user registry changes in the Default user's profile, which accounts
/// created later start from, as zeroframe setup --new-users does.</param>
/// <param name="Items">As <see cref="PlanApplyParams.Items"/>.</param>
public sealed record SetupApplyParams(bool SkipRestorePoint = false, bool NewUsers = false, IReadOnlyList<PlanItem>? Items = null);

/// <summary>The run has started; apply.progress and apply.finished events follow with this batch id.</summary>
public sealed record ApplyStarted(string BatchId);

public sealed record UnknownTweak(string Id, string Title, string? Reason);

/// <summary>A tweak that takes a feature away, which setup asks about once.</summary>
/// <param name="Loses">What applying it takes away, e.g. "Win+Shift+S screenshots".</param>
/// <param name="State">"applied" when the feature is gone already.</param>
/// <param name="SuggestRemove">Zeroframe suggests removing it, so its switch starts on; it stays unanswered until setup.answer
/// saves an answer.</param>
public sealed record SetupChoice(string Id, string Title, string Category, string Loses, TweakState State, bool SuggestRemove);

/// <summary>What setup would do with the saved selection.</summary>
/// <param name="Items">Selected tweaks with changes left, dependencies first, otherwise in catalog order; then the scan's
/// automatic fixes (category "scan"), which run in the same batch.</param>
/// <param name="ChangeCount">Single changes across those tweaks.</param>
/// <param name="Unknown">Selected tweaks the engine couldn't read; setup skips them.</param>
/// <param name="Warnings">E.g. ids the saved selection names that this version doesn't have, defaults it leaves out with where to
/// bring them back, or why the default selection is used.</param>
/// <param name="Choices">Features the saved selection doesn't say whether to keep, which setup leaves as they are until
/// setup.answer saves an answer. Empty without admin, when the saved selection can't be read.</param>
/// <param name="MemoryIntegrityBlockers">When the items turn Memory integrity on: installed drivers it may keep from loading
/// after the restart, known holes first. Empty otherwise.</param>
public sealed record SetupPreview(
    IReadOnlyList<PlanItem> Items,
    bool RebootRequired,
    IReadOnlyList<string> AddedDependencies,
    int ChangeCount,
    int AlreadyApplied,
    int NotApplicable,
    IReadOnlyList<UnknownTweak> Unknown,
    IReadOnlyList<string> Warnings,
    IReadOnlyList<SetupChoice> Choices,
    IReadOnlyList<MemoryIntegrityBlocker> MemoryIntegrityBlockers);

/// <summary>Answers to setup's choices, saved in the selection: removed ones are included, kept ones excluded.</summary>
public sealed record SetupAnswerParams(IReadOnlyList<string> Remove, IReadOnlyList<string> Keep);

/// <param name="Index">Position in the run, dependencies first; every tweak gets one terminal status.</param>
/// <param name="Message">Why it was skipped or failed, that it takes a restart, or what it didn't make for new accounts; null otherwise.</param>
public sealed record ApplyProgress(string BatchId, int Index, int Total, string TweakId, TweakStepStatus Status, string? Message);

/// <summary>A restore point is being made; the tweaks follow.</summary>
public sealed record ApplyRestorePoint(string BatchId);

/// <summary>The run is over; reads made now see its changes.</summary>
/// <param name="Journaled">A batch with changes was saved, so History lists it and can undo it. False when nothing needed changing,
/// the run stopped first, or every tweak failed and its changes were rolled back.</param>
/// <param name="RestorePointError">The restore point failed; when not journaled, nothing changed and the run can be retried without one.</param>
/// <param name="Error">The run stopped on an unexpected error; changes made before it stay in the batch.</param>
/// <param name="Explorer">How restarting Explorer went, after a run that changed settings it reads only when it starts and needs no
/// restart of Windows; null when it wasn't restarted for that reason.</param>
/// <param name="Recheck">Titles of tweaks in effect from an earlier run that a driver this run changed may have reset, and that
/// this run didn't make again.</param>
public sealed record ApplyFinished(string BatchId, bool Journaled, string? RestorePointError, bool RebootRequired, string? Error,
    ExplorerRestartResult? Explorer, IReadOnlyList<string> Recheck);

public enum HistoryStatus { Applied, Partial, Reverted }

/// <param name="InEffect">Changes not undone yet, including those whose undo failed.</param>
/// <param name="UndoFailed">Changes whose last undo failed; undoing again retries them.</param>
/// <param name="StaysOnUndo">It installed a security driver it checked, still in effect, which undo leaves installed.</param>
/// <param name="Kept">Changes undone that undo left in place on purpose, such as a security driver that stays installed.</param>
/// <param name="UndoWith">Same-batch dependent tweak ids included when this tweak is undone alone.</param>
public sealed record HistoryTweak(string Id, string Title, int Changes, int InEffect, int UndoFailed, bool StaysOnUndo, int Kept,
    IReadOnlyList<string> UndoWith);

/// <param name="Readable">False when another Zeroframe version wrote the batch: it is listed, but can't be undone here.</param>
/// <param name="LastEntry">Highest Seq across every journal entry, including rolled-back ones; -1 for a readable empty batch,
/// null only when the batch could not be read. Undo submits this exact confirmation token.</param>
/// <param name="BackupFolder">The admin-only folder holding the registry values the batch replaced, as a .reg file, while the
/// batch is in effect, and after a full undo when it holds what undo couldn't put back exactly; null when it has none.
/// Zeroframe never imports it: undo runs from the journal.</param>
public sealed record HistoryBatch(
    string Id,
    DateTimeOffset AppliedAt,
    bool RestorePoint,
    HistoryStatus Status,
    int Changes,
    int InEffect,
    int UndoFailed,
    bool Readable,
    IReadOnlyList<HistoryTweak> Tweaks,
    int? LastEntry,
    string? BackupFolder);

/// <param name="TweakIds">Undo only these tweaks' changes; null means every change, and an empty list is refused.</param>
/// <param name="LastEntry">Required confirmed readable batch extent, including zero; never inferred from current history.</param>
public sealed record RevertParams([property: JsonRequired] string BatchId, [property: JsonRequired] int LastEntry,
    IReadOnlyList<string>? TweakIds = null);

/// <summary>A batch's confirmed extent; null only when History could not read it.</summary>
public sealed record RevertBatchExtent([property: JsonRequired] string BatchId, [property: JsonRequired] int? LastEntry);

public sealed record RevertAllParams([property: JsonRequired] IReadOnlyList<RevertBatchExtent> Batches);

public sealed record RevertDependent(string Id, string Title);

/// <param name="Errors">One line per change whose undo failed: "description: reason".</param>
/// <param name="LeftOut">Tweaks setup applied until now and leaves out from now on: undoing one tweak, alone or as its batch's
/// only one, leaves it out, with the selected tweaks that need it.</param>
/// <param name="Explorer">How restarting Explorer went, after an undo that put back settings it reads only when it starts; null
/// when none was put back.</param>
/// <param name="Kept">One line per change undo left in place on purpose, such as a security driver: "description: why". Not
/// counted in Restored.</param>
/// <param name="OtherAccounts">One line per change left in effect for another account to undo, "description: why": another
/// account's own settings, or an app that would come back for the wrong one
/// (<see cref="Zeroframe.Core.Engine.RevertResult.OtherAccounts"/>). Not in Errors: undoing again from here can't help.</param>
/// <param name="RebootRequired">Finishing the undo takes a restart of Windows, as removing a driver can.</param>
/// <param name="SucceededDependents">Automatically included tweaks whose selected entries no longer need undo.</param>
/// <param name="FailedDependents">Automatically included tweaks with entries still needing undo, including held or skipped ones.</param>
public sealed record RevertSummary(int Restored, IReadOnlyList<string> Errors, IReadOnlyList<LeftOutTweak> LeftOut, ExplorerRestartResult? Explorer,
    IReadOnlyList<string> Kept, IReadOnlyList<string> OtherAccounts, bool RebootRequired,
    IReadOnlyList<RevertDependent> SucceededDependents, IReadOnlyList<RevertDependent> FailedDependents);

/// <summary>A tweak setup leaves out, with where to pick it again.</summary>
/// <param name="Category">"apps" for an app, picked again on the Apps screen; any other tweak is applied again from Optimize,
/// unless it comes back with another.</param>
/// <param name="BackWith">The listed tweak it needs, by id: selecting that app on the Apps screen, or applying that tweak from
/// Optimize, brings this one back into setup too. Null for a tweak picked again on its own.</param>
public sealed record LeftOutTweak(string Id, string Title, string Category, string? BackWith);

/// <param name="Current">What the PC has now.</param>
/// <param name="Recommended">What it should be: mostly the Windows default, a monitor's top rate for the refresh finding.</param>
/// <param name="Instructions">What to do by hand when there is no automatic fix.</param>
/// <param name="Fixable">scan.fix can set it (undoable).</param>
/// <param name="FixDescription">What the fix does, e.g. "Restores the Windows default"; null without one.</param>
public sealed record ScanFinding(
    string Id,
    string Title,
    Severity Severity,
    string Current,
    string Recommended,
    string Explanation,
    string? Instructions,
    IReadOnlyList<Source> Sources,
    bool Fixable,
    bool FixRequiresReboot,
    string? FixDescription);

/// <param name="Skipped">Checks that couldn't run, with the reason (usually "needs admin").</param>
public sealed record ScanReport(IReadOnlyList<ScanFinding> Findings, IReadOnlyList<string> Skipped);

/// <param name="Items">As <see cref="PlanApplyParams.Items"/>.</param>
public sealed record ScanFixParams(IReadOnlyList<string> FindingIds, bool SkipRestorePoint = false, IReadOnlyList<PlanItem>? Items = null);

/// <summary>The change running now, or the last one since Zeroframe started: what a page that loads again takes up.</summary>
/// <param name="Run">The last plan.apply, setup.apply or scan.fix; null when none started.</param>
/// <param name="Undo">The last undo; null when none started.</param>
public sealed record ChangeStatus(RunStatus? Run, UndoStatus? Undo);

/// <summary>A run as its events told it so far.</summary>
/// <param name="Method">The method that started it: plan.apply, setup.apply or scan.fix.</param>
/// <param name="TweakIds">plan.apply's picks; empty for the other methods.</param>
/// <param name="FindingIds">scan.fix's findings; empty for the other methods.</param>
/// <param name="NewUsers">setup.apply's newUsers; false for the other methods.</param>
/// <param name="SkipRestorePoint">It runs without a restore point, after one failed.</param>
/// <param name="Items">What the run was planned to change, in order: the request's items, or the tweaks it applies when it
/// listed none.</param>
/// <param name="RestorePoint">apply.restorePoint was sent.</param>
/// <param name="Progress">Each apply.progress sent, in order.</param>
/// <param name="Finished">apply.finished; null while the run goes on.</param>
public sealed record RunStatus(
    string Method,
    string BatchId,
    IReadOnlyList<string> TweakIds,
    IReadOnlyList<string> FindingIds,
    bool NewUsers,
    bool SkipRestorePoint,
    IReadOnlyList<PlanItem> Items,
    bool RestorePoint,
    IReadOnlyList<ApplyProgress> Progress,
    ApplyFinished? Finished);

/// <summary>An undo of history.revert or history.revertAll; undo.finished carries it once it is over.</summary>
/// <param name="BatchId">The batch undone; null for every batch (history.revertAll).</param>
/// <param name="TweakIds">Only these tweaks of the batch; null for all of them.</param>
/// <param name="Summary">What it did; null while it runs and when it failed.</param>
/// <param name="Error">Why it failed, as its reply said; null otherwise.</param>
public sealed record UndoStatus(string? BatchId, IReadOnlyList<string>? TweakIds, bool Running, RevertSummary? Summary, ChangeError? Error);

/// <summary>A failed request's error, as its reply carries it.</summary>
public sealed record ChangeError(string Code, string Message);

/// <summary>
/// One row on the Apps screen: an apps-category tweak, another installed package (one tweak each, "apps.package." and its
/// name), or an app Zeroframe keeps.
/// </summary>
/// <param name="TweakId">The tweak that removes or blocks the app; null for kept apps.</param>
/// <param name="Packages">Package names the tweak removes, or the kept packages.</param>
/// <param name="State">"applied" means removed or blocked; null for kept apps.</param>
/// <param name="Guarded">Kept: on the keep list, a framework or part of Windows. Never removed, can't be selected.</param>
/// <param name="Reason">Why it's kept; null for tweak rows.</param>
/// <param name="Selected">In the saved selection, so setup includes it.</param>
/// <param name="Rating">Win11Debloat's rating of another installed package; null when it doesn't rate it, and for catalog
/// and kept rows.</param>
/// <param name="Package">Another installed package the catalog doesn't have: one Zeroframe can remove, or a kept one. A picked
/// package that is gone stays listed, applied.</param>
public sealed record AppEntry(
    string? TweakId,
    string Title,
    string Description,
    IReadOnlyList<string> Packages,
    Tier? Tier,
    TweakState? State,
    bool Guarded,
    string? Reason,
    bool Selected,
    AppRating? Rating,
    bool Package);

public sealed record SetSelectedParams(string TweakId, bool Selected);

/// <param name="AlsoLeftOut">Titles of selected tweaks that need the app (or a kept feature) gone, left out with it.</param>
/// <param name="AlsoBack">Titles of tweaks that leaving the app out had left out, back in the selection with it; for
/// tweaks.select, every other tweak that rejoins with it, such as what it needs.</param>
public sealed record SelectionChange(IReadOnlyList<string> AlsoLeftOut, IReadOnlyList<string> AlsoBack);

public sealed record SessionAction(string Id, string Title, bool Enabled);

public sealed record GameProfile(string Exe, string DisplayName, bool Running, IReadOnlyList<SessionAction> SessionActions);

public sealed record SetActionParams(string Exe, string ActionId, bool Enabled);

/// <param name="Items">By section in Core's order, each a core section or a game's id; a game's in the order its settings are checked.</param>
/// <param name="Games">Each game whose rows <paramref name="Items"/> holds, with the account they read; empty when none.</param>
/// <param name="CanMark">Done marks can be read and saved: they live in the admin-only database, which can also fail to open.</param>
/// <param name="PortHistory">Events from the local Windows log, or null if the log could not be read.</param>
public sealed record ChecklistReport(
    IReadOnlyList<ChecklistItem> Items,
    IReadOnlyList<ChecklistGame> Games,
    DateTimeOffset Taken,
    ChecklistCounts Counts,
    bool CanMark,
    PortHistory? PortHistory);

public sealed record SetDoneParams(string Id, bool Done);

/// <param name="Params">The params record; null for a method without params.</param>
/// <param name="Result">The result type; null for a method that returns nothing.</param>
/// <param name="Mutates">True when the method changes the PC (apply or undo) and must not be cancelled mid-flight.</param>
public sealed record RpcMethodInfo(string Name, Type? Params, Type? Result, bool Mutates = false);

public sealed record RpcEventInfo(string Name, Type Payload);

public static class RpcContract
{
    public const string ApplyProgressEvent = "apply.progress";
    public const string ApplyRestorePointEvent = "apply.restorePoint";
    public const string ApplyFinishedEvent = "apply.finished";
    public const string UndoFinishedEvent = "undo.finished";

    public static IReadOnlyList<RpcMethodInfo> Methods { get; } =
    [
        new("system.getInfo", null, typeof(SystemInfo)),
        new("system.restart", null, null),
        new("tweaks.list", typeof(TweaksListParams), typeof(IReadOnlyList<TweakSummary>)),
        new("tweaks.get", typeof(IdParams), typeof(TweakDetails)),
        new("tweaks.select", typeof(IdParams), typeof(SelectionChange)),
        new("plan.preview", typeof(TweakIdsParams), typeof(PlanPreview)),
        new("plan.apply", typeof(PlanApplyParams), typeof(ApplyStarted), Mutates: true),
        new("setup.preview", null, typeof(SetupPreview)),
        new("setup.answer", typeof(SetupAnswerParams), typeof(SelectionChange)),
        new("setup.apply", typeof(SetupApplyParams), typeof(ApplyStarted), Mutates: true),
        new("history.list", null, typeof(IReadOnlyList<HistoryBatch>)),
        new("history.revert", typeof(RevertParams), typeof(RevertSummary), Mutates: true),
        new("history.revertAll", typeof(RevertAllParams), typeof(RevertSummary), Mutates: true),
        new("scan.run", null, typeof(ScanReport)),
        new("scan.fix", typeof(ScanFixParams), typeof(ApplyStarted), Mutates: true),
        new("changes.status", null, typeof(ChangeStatus)),
        new("apps.list", null, typeof(IReadOnlyList<AppEntry>)),
        new("apps.setSelected", typeof(SetSelectedParams), typeof(SelectionChange)),
        new("games.list", null, typeof(IReadOnlyList<GameProfile>)),
        new("games.setAction", typeof(SetActionParams), null),
        new("checklist.list", null, typeof(ChecklistReport)),
        new("checklist.setDone", typeof(SetDoneParams), null),
    ];

    public static IReadOnlyList<RpcEventInfo> Events { get; } =
    [
        new(ApplyProgressEvent, typeof(ApplyProgress)),
        new(ApplyRestorePointEvent, typeof(ApplyRestorePoint)),
        new(ApplyFinishedEvent, typeof(ApplyFinished)),
        new(UndoFinishedEvent, typeof(UndoStatus)),
    ];
}
