using System.ComponentModel;
using Microsoft.Data.Sqlite;
using Zeroframe.Core.Checklist;
using Zeroframe.Core.Games;
using Zeroframe.Core.Model;
using Zeroframe.Core.Platform.Windows;
using Zeroframe.Core.Scan;
using Zeroframe.Core.Storage;
using Zeroframe.Host.Contract;
using ChecklistReportDto = Zeroframe.Host.Contract.ChecklistReport;

namespace Zeroframe.Host;

internal sealed partial class HostMethods
{
    // SMBIOS text a board maker left unfilled.
    private static readonly HashSet<string> Placeholders = new(StringComparer.OrdinalIgnoreCase)
    {
        "To Be Filled By O.E.M.", "Default string", "System manufacturer", "System Product Name", "O.E.M.", "Not Applicable",
    };

    // Game policy (Vanguard), not game support: resolves VALORANT's installed fact from the game registry.
    private static readonly string? ValorantFact =
        GameModules.All.FirstOrDefault(m => m.Id == "valorant")?.Detection?.Fact;

    // ---- Checklist

    private async Task<ChecklistReportDto> ListChecklist(CancellationToken cancellationToken)
    {
        // The marks are optional: when they can't be read, the checklist still shows, without marking.
        var marks = await Task.Run<string[]?>(() =>
        {
            if (!_services.Elevated)
                return null;
            try
            {
                return ChecklistMarks();
            }
            catch (Exception e) when (e is RpcException { Code: "storage" } or SqliteException)
            {
                return null;
            }
        }, cancellationToken);
        return await Run(() =>
        {
            // As another account, Setup leaves the user's own settings out, and the game settings here aren't the player's.
            var report = new ChecklistBuilder(_services.Platform(), _services.ChecklistSources(), _services.Checklist, _services.GameSettingsFolders, _services.Time)
                { OtherAccount = _services.OtherAccount }
                .Build((marks ?? []).ToHashSet(StringComparer.Ordinal));
            _checklistIds = report.Items.Select(i => i.Id).ToHashSet(StringComparer.Ordinal);
            return new ChecklistReportDto(report.Items, report.Games, report.Taken, report.Counts, marks is not null, report.PortHistory);
        }, "checklist.list", cancellationToken);
    }

    private async Task<object?> MarkChecklist(SetDoneParams p)
    {
        RequireAdmin();
        RequireIdle();
        return await Run<object?>(() =>
        {
            RequireIdle();
            var done = ChecklistMarks().ToHashSet(StringComparer.Ordinal);
            // Like the CLI: mark only what the checklist shows (VALORANT ids depend on the game's files), but a saved mark can
            // always go.
            if (p.Done && !_checklistIds.Contains(p.Id))
                throw new RpcException("notFound", $"The checklist has no item \"{p.Id}\". Check again and retry.");
            if (p.Done ? !done.Add(p.Id) : !done.Remove(p.Id))
                return null;
            Settings.Set(SettingsStore.ChecklistKey, done.Order(StringComparer.Ordinal).ToArray());
            return null;
        });
    }

    // ---- System

    /// <summary>
    /// Restarts Windows, for changes that take effect after a restart. Refused while a change runs: ending the session then
    /// would cut it off between journal writes (the window holds a restart off then, too). Holds the change lane while
    /// Windows takes the request, so no run starts meanwhile.
    /// </summary>
    private async Task<object?> RestartWindows()
    {
        RequireAdmin();
        BeginChange();
        try
        {
            await Task.Run(_services.Restart);
            return null;
        }
        catch (Win32Exception e)
        {
            throw new RpcException("restart", $"Windows didn't restart: {e.Message} {WindowsRestart.Advice(e)}");
        }
        finally
        {
            EndChange();
        }
    }

    /// <summary>Each part on its own: a part Windows won't give is null or empty, and the rest still shows.</summary>
    private SystemInfo ReadSystemInfo()
    {
        var sources = _services.ChecklistSources();
        var os = Read(() =>
        {
            var o = _services.System.Os();
            return new OsSummary(o.Caption, o.DisplayVersion, o.Build);
        }) ?? new OsSummary("Windows", null, null);
        var cpu = Read(() =>
        {
            var p = sources.Processor();
            return new CpuSummary(p.Name.Trim(), p.Cores, p.LogicalProcessors);
        });
        // NVIDIA's own version ("610.88") rather than Windows' ("32.0.16.1088").
        var nvidiaDriver = Read(() => sources.NvidiaDriver()?.Version);
        var gpus = Read(() => _services.System.Gpus()
            .Select(g => new GpuSummary(g.Name,
                g.InstanceId.Contains("VEN_10DE", StringComparison.OrdinalIgnoreCase) && nvidiaDriver is not null ? nvidiaDriver : g.Driver))
            .ToList()) ?? [];
        var ramBytes = ReadValue<ulong>(() => sources.Memory().Aggregate(0UL, (sum, m) => sum + m.Bytes));
        var board = Read(() => Board(sources.Firmware()));
        var displays = Read(() => sources.Displays()
            .Select(d => new DisplaySummary(d.Name, d.Width, d.Height, d.RefreshHz, d.Primary, d.Virtual))
            .ToList()) ?? [];

        var vanguard = new VanguardReadiness(
            ReadValue<bool>(() => sources.TpmVersion() == 2),
            // Absent on a legacy BIOS boot, where Secure Boot can't be on.
            ReadValue<bool>(() => _services.Registry.Get(RegHive.HKLM, Scanner.SecureBootState, "UEFISecureBootEnabled")?.ToNative() is 1u),
            ReadValue(_services.System.MemoryIntegrityRunning),
            ValorantFact is { } fact && _services.Facts.Contains(fact));
        return new SystemInfo(os, cpu, gpus, ramBytes is > 0 ? (int)Math.Round(ramBytes.Value / (double)(1UL << 30)) : null,
            board, displays, vanguard, _services.Elevated, _services.OtherAccount?.Notice);
    }

    /// <summary>The board's maker and model, without SMBIOS placeholders; null when the model isn't given.</summary>
    internal static BoardSummary? Board(FirmwareInfo f)
    {
        static string? Given(string? text) => text?.Trim() is { Length: > 0 } t && !Placeholders.Contains(t) ? t : null;
        if (Given(f.BoardProduct) is not { } product)
            return null;
        // "Gigabyte Technology Co., Ltd." reads better as "Gigabyte".
        var maker = Given(f.BoardMaker)?.Split([' ', ','], StringSplitOptions.RemoveEmptyEntries).FirstOrDefault();
        return new BoardSummary(maker is null ? product : $"{maker} {product}", f.BiosVersion?.Trim());
    }

    private static T? Read<T>(Func<T?> read) where T : class
    {
        try
        {
            return read();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
    }

    private static T? ReadValue<T>(Func<T?> read) where T : struct
    {
        try
        {
            return read();
        }
        catch (Exception e) when (e is not OutOfMemoryException)
        {
            return null;
        }
    }
}
