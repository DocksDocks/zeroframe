using Zeroframe.Core.Platform.Windows;

namespace Zeroframe.Core.Tests;

public sealed class PowerShellRunnerTests
{
    [Fact]
    public void Quoted_values_come_back_unchanged()
    {
        string[] values = ["it's", "x’; Write-Output INJECTED; ’", "a‘b‚c‛d"];
        var script = "@(" + string.Join(", ", values.Select(PowerShellRunner.Quote)) + ") | ConvertTo-Json -Compress";

        var output = PowerShellRunner.RunJson<string[]>(script);

        Assert.Equal(values, output);
        Assert.DoesNotContain("INJECTED", output);
    }

    [Fact]
    public void CreateStartInfo_removes_a_seeded_PSModulePath()
    {
        var seeded = false;

        var start = PowerShellRunner.CreateStartInfo("Write-Output 'ok'", env =>
        {
            seeded = true;
            env["PSModulePath"] = @"C:\Program Files\PowerShell\7\Modules";
            env["ZEROFRAME_TEST_ENV"] = "kept";
        });

        Assert.True(seeded);
        Assert.False(start.Environment.ContainsKey("PSModulePath"));
        Assert.Equal("kept", start.Environment["ZEROFRAME_TEST_ENV"]);
    }

    [Fact]
    public void A_PowerShell_7_module_path_inherited_from_the_parent_is_left_out()
    {
        // As a PowerShell 7 window passes it on: its own copy of a module Windows PowerShell has too, listed first.
        using var folder = new TempFolder();
        folder.Write(@"Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1",
            "@{ ModuleVersion = '7.0.0.0'; GUID = 'a94c8c7e-9810-47c0-b8af-65089c13a35a'; PowerShellVersion = '7.0'; CompatiblePSEditions = @('Core'); CmdletsToExport = @('Get-AuthenticodeSignature') }");
        var acpi = PowerShellRunner.Quote(Path.Combine(Environment.SystemDirectory, @"drivers\acpi.sys"));

        var status = PowerShellRunner.Run(
            $"[Console]::Out.Write((Get-AuthenticodeSignature {acpi}).Status.ToString())",
            seedEnvironment: env =>
            {
                var inherited = env.TryGetValue("PSModulePath", out var existing) ? existing : null;
                env["PSModulePath"] = string.IsNullOrEmpty(inherited) ? folder.Root : $"{folder.Root};{inherited}";
            });

        Assert.Equal("Valid", status);
    }
}

public sealed class PowerShellRunnerAccessDeniedTests
{
    [Fact]
    public void Access_denied_is_recognised_whatever_the_display_language()
    {
        // Thrown with the PermissionDenied category, as cmdlets and CIM do; the text itself is irrelevant.
        var script = "Write-Error -Message 'Acesso negado.' -Category PermissionDenied";

        Assert.Throws<UnauthorizedAccessException>(() => PowerShellRunner.Run(script));
    }
}
