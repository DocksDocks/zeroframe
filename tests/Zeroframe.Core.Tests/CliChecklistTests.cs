using Zeroframe.Cli;
using Zeroframe.Core.Checklist;

namespace Zeroframe.Core.Tests;

/// <summary>How "zeroframe checklist" prints a report; nothing here reads or changes the PC.</summary>
public class CliChecklistTests
{
    private static readonly DateTimeOffset Taken = new(2026, 10, 27, 20, 0, 0, TimeSpan.Zero);

    private static ChecklistItem Item(string id, ChecklistStatus status, string detected, bool done) => new(
        id, "valorant", "VSync", status, detected, "Set it to Off.", done, Optional: false, "", [], []);

    [Fact]
    public void The_console_attributes_results_to_the_check_not_to_Windows()
    {
        // A game setting: the value comes from VALORANT's settings file, not from Windows.
        var report = new ChecklistReport(
            [Item("valorant.vsync", ChecklistStatus.Action, "On", done: true), Item("valorant.display-mode", ChecklistStatus.Action, "Windowed", done: false)],
            [new ChecklistGame("valorant", "VALORANT", "7c1a90d4-eu")], Taken, new PortHistory(0, 0, null));

        var lines = Commands.ChecklistLines(report, "PC", elevated: true);

        Assert.Contains("Checklist for PC, 2026-10-27 20:00, VALORANT account 7c1a90d4-eu", lines);
        Assert.Contains("VALORANT", lines);
        Assert.Contains("  1 marked done, but the check still found a value to change", lines);
        Assert.Contains("          Marked done, but the check still found the value above.", lines);
        Assert.Contains("! The check found something to change or review: the note under it says what and when.", lines);
        Assert.Contains("done! You marked it done, but the check still found a value to change.", lines);
        Assert.DoesNotContain(lines, l => l.Contains("Windows s", StringComparison.Ordinal));
    }
}
