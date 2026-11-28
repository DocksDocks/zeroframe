using Zeroframe.Core.Model;
using Zeroframe.Core.Platform;

namespace Zeroframe.Core.Engine.Handlers;

/// <param name="Installed">OneDrive was installed for the user, so undo sets it up again.</param>
/// <param name="Run">The Run entry that would set OneDrive up at the user's next sign-in; null when absent.</param>
/// <param name="RunOnce">The same entry under RunOnce; null when absent.</param>
public sealed record OneDriveSnapshot(bool Installed, RegValue? Run, RegValue? RunOnce);

/// <summary>
/// Uninstalls the signed-in user's OneDrive app with Windows' OneDriveSetup.exe /uninstall, as Microsoft's VDI guide does,
/// and removes a OneDrive setup waiting for their next sign-in. Like Sophia Script, it refuses while a OneDrive account is
/// signed in on this PC. Undo has Windows' setup install OneDrive at the next sign-in, as Microsoft's Sysprep article does:
/// OneDrive doesn't run as administrator, and Zeroframe does. The Run and RunOnce values it deletes are registry writes of
/// their own (<see cref="IReportsRegistryWrites"/>), named by their key.
/// </summary>
public sealed class OneDriveHandler(PlatformContext platform) : OperationHandler<OneDriveUninstallOp, OneDriveSnapshot>(platform), IReportsRegistryWrites
{
    /// <summary>Settings' list of the user's installed apps; a per-user OneDrive's entry is named "Microsoft OneDrive".</summary>
    internal const string UninstallRoot = @"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    internal const string DisplayName = "Microsoft OneDrive";
    /// <summary>One subkey per account added to OneDrive (Personal, Business1...), with UserEmail while it is signed in.</summary>
    internal const string AccountsKey = @"Software\Microsoft\OneDrive\Accounts";
    internal const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    internal const string RunOnceKey = @"Software\Microsoft\Windows\CurrentVersion\RunOnce";
    internal const string SetupValue = "OneDriveSetup";

    // Microsoft's detection rule for a per-machine install: Version under this key, in the 32-bit view on 64-bit Windows.
    private static readonly string[] MachineKeys = [@"SOFTWARE\Microsoft\OneDrive", @"SOFTWARE\WOW6432Node\Microsoft\OneDrive"];

    private RegistryWrites? _writes;

    public void ReportTo(RegistryWrites? writes) => _writes = writes;

    public override string Describe(OneDriveUninstallOp op) => "Uninstall the OneDrive app for this account";

    public override OpEvaluation Evaluate(OneDriveUninstallOp op)
    {
        if (MachineKeys.Any(key => Registry.Get(RegHive.HKLM, key, "Version") is not null))
            return OpEvaluation.NotApplicable("Installed for all users; uninstall it in Settings > Apps");
        var installed = Installed();
        var waiting = Waiting(RunKey) is not null || Waiting(RunOnceKey) is not null;
        return OpEvaluation.Of(!installed && !waiting, installed ? "installed" : waiting ? "installs at next sign-in" : "not installed", "not installed");
    }

    public override OneDriveSnapshot Capture(OneDriveUninstallOp op)
    {
        var installed = Installed();
        if (installed && SignedIn())
            throw new InvalidOperationException("OneDrive is signed in. Unlink this PC in OneDrive's settings first.");
        // The user's own copy, which the Uninstall entry names, is never run: anything the user runs can replace it.
        if (installed && Platform.OneDrive.Find() is null)
            throw new InvalidOperationException("Windows has no OneDriveSetup.exe. Uninstall OneDrive in Settings > Apps.");
        return new(installed, Waiting(RunKey), Waiting(RunOnceKey));
    }

    public override void Apply(OneDriveUninstallOp op)
    {
        if (Installed())
        {
            Platform.OneDrive.Uninstall();
            if (Installed())
                throw new InvalidOperationException("OneDrive's uninstaller finished, but OneDrive is still installed.");
        }
        Registry.Delete(RegHive.HKCU, RunKey, SetupValue);
        _writes?.Wrote(RunKey);
        Registry.Delete(RegHive.HKCU, RunOnceKey, SetupValue);
        _writes?.Wrote(RunOnceKey);
    }

    public override void Restore(OneDriveUninstallOp op, OneDriveSnapshot snapshot)
    {
        if (snapshot.Run is { } run)
            Registry.Set(RegHive.HKCU, RunKey, SetupValue, run);
        _writes?.Undid(RunKey);
        if (snapshot.RunOnce is { } once)
            Registry.Set(RegHive.HKCU, RunOnceKey, SetupValue, once);
        _writes?.Undid(RunOnceKey);
        if (!snapshot.Installed || Installed())
            return;
        if (Platform.OneDrive.Find() is null)
            throw new InvalidOperationException("Windows' OneDriveSetup.exe is gone. Reinstall OneDrive from Microsoft.");
        Platform.OneDrive.InstallAtNextSignIn();
    }

    private IRegistry Registry => Platform.Registry;

    private bool Installed() =>
        Registry.SubKeyNames(RegHive.HKCU, UninstallRoot)
            .Any(key => Registry.Get(RegHive.HKCU, $@"{UninstallRoot}\{key}", "DisplayName")?.ToNative() is DisplayName);

    private bool SignedIn() =>
        Registry.SubKeyNames(RegHive.HKCU, AccountsKey)
            .Any(account => Registry.Get(RegHive.HKCU, $@"{AccountsKey}\{account}", "UserEmail")?.ToNative() is string { Length: > 0 });

    private RegValue? Waiting(string key) => Registry.Get(RegHive.HKCU, key, SetupValue);
}
