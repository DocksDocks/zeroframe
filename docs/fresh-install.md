# Fresh install

Zeroframe has no installer. Download or publish the single portable `Zeroframe.exe`, carry it to the new Windows and
run it there. This page covers the first run by hand and, if you install Windows from a USB drive with an answer file,
a command that applies a saved profile the first time you sign in.

## What to bring

- `Zeroframe.exe` from [Releases](https://github.com/DocksDocks/zeroframe/releases) or `publish\Zeroframe\Zeroframe.exe`
  that `scripts\publish.ps1` builds (see [Publish](../README.md#publish)). It is a single portable native Rust + Rune
  executable with no sibling binaries and no .NET or WebView2 Runtime dependency.
- A profile, if you want the choices you made on another PC. In an admin terminal on that PC:

  ```powershell
  Zeroframe.exe export-profile D:\Zeroframe\profile.json
  ```

  A profile holds your choices (catalog profiles, tweaks included and excluded), not the changes, so it works on other
  hardware: tweaks that don't fit the new PC are skipped there.

## First run by hand

1. Sign in with an administrator account.
2. Copy `Zeroframe.exe` into `C:\Program Files\Zeroframe`; File Explorer asks for admin. Zeroframe runs as
   administrator, so keep it where only administrators can change its files. Any program you run can change a folder in
   your user folder, or one you make in `C:\`.
3. Look at Smart App Control in Windows Security > App & browser control. `Zeroframe.exe` isn't signed. When Smart App
   Control is On, Windows blocks unsigned apps that Microsoft's app intelligence doesn't know, and there is no exception
   for a single app. Zeroframe never changes this setting; turning it off is your call.
4. Open Terminal as administrator, and look before you change anything:

   ```powershell
   cd "C:\Program Files\Zeroframe"
   .\Zeroframe.exe status    # admin rights, detected hardware, history
   .\Zeroframe.exe plan      # what setup would change; changes nothing
   .\Zeroframe.exe setup     # makes a restore point, then asks before changing anything
   ```

   To use a profile instead of the default selection, run `.\Zeroframe.exe plan --profile D:\Zeroframe\profile.json`,
   then `.\Zeroframe.exe apply --profile D:\Zeroframe\profile.json`. Apply saves the profile as this PC's selection, so
   later runs of `setup` keep it.

   The desktop window does the same: double-click `Zeroframe.exe`, which asks for admin.
5. If setup stops because it couldn't make a restore point, nothing changed. Turn on System Protection for drive C:
   (search "Create a restore point", then Configure), or run it again with `--no-restore-point`. Either way every
   change goes into the undo history: `Zeroframe.exe history` lists the batches, and `Zeroframe.exe revert <batch>` or
   `Zeroframe.exe revert --all` undoes them.
6. Restart when Zeroframe says a change needs it (`Zeroframe.exe setup --restart` does it for you), then run
   `Zeroframe.exe checklist` to see supported settings detected on this PC and, when available, its local port
   exhaustion history. Port exhaustion history is read-only and does not count toward checklist progress.
7. Tweaks for software that isn't installed yet don't apply. After you install the GPU driver and your games, and start
   each supported game once so its settings files exist (VALORANT: sign in to it once), run `Zeroframe.exe plan` again,
   and `Zeroframe.exe setup` if it lists changes.

## Optional: apply a profile at first sign-in

Windows Setup reads an answer file named `Autounattend.xml` from the root of a USB drive. The `FirstLogonCommands` in
it run once, the first time a user signs in, and run elevated when that user is an administrator. The command below
looks for a `Zeroframe` folder at the root of every drive, copies it to `C:\Program Files\Zeroframe` and applies the
`profile.json` in it.

Zeroframe doesn't make answer files. Add this element to your own, in the `oobeSystem` pass, inside the
`Microsoft-Windows-Shell-Setup` component (with its `wcm` namespace declared, as Windows System Image Manager writes
it):

```xml
<FirstLogonCommands>
   <SynchronousCommand wcm:action="add">
      <CommandLine>powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$from = Get-PSDrive -PSProvider FileSystem | ForEach-Object { Join-Path $_.Root 'Zeroframe' } | Where-Object { Test-Path (Join-Path $_ 'Zeroframe.exe') } | Select-Object -First 1; if ($from) { $to = Join-Path $env:ProgramFiles 'Zeroframe'; Copy-Item -LiteralPath $from -Destination $to -Recurse; &amp; (Join-Path $to 'Zeroframe.exe') apply --profile (Join-Path $to 'profile.json') --yes --no-restore-point *&gt; (Join-Path $to 'first-logon.log') }"</CommandLine>
      <Description>Zeroframe: apply the saved profile</Description>
      <Order>1</Order>
   </SynchronousCommand>
</FirstLogonCommands>
```

The USB drive then holds:

```
Autounattend.xml
Zeroframe\Zeroframe.exe the single portable Zeroframe.exe
Zeroframe\profile.json  from Zeroframe.exe export-profile
```

What the command does:

- `--yes` answers apply's question, since nobody is there to answer it.
- `--no-restore-point`: a fresh Windows has nothing to go back to, and when System Protection is off a restore point
  would stop the run before it changes anything. The undo history still records every change.
- Everything Zeroframe prints goes to `C:\Program Files\Zeroframe\first-logon.log`. A finished run ends with
  `Done: <n> changes in batch <id>.`, and `Zeroframe.exe history` lists the batch.
- `-ExecutionPolicy Bypass` applies to this one PowerShell process only. Microsoft notes that PowerShell can fail its
  execution policy check during sign-in, before the desktop is ready, and that Bypass skips the check.
- The command is 501 characters; Windows takes up to 1024.

From Microsoft's pages on these settings:

- `FirstLogonCommands` work only in the `oobeSystem` pass, and aren't supported in S mode (the page names Windows 10
  in S mode).
- If the first account isn't an administrator, the commands may not run: with User Account Control on, Windows asks
  for an administrator, and Cancel skips them.
- Windows now starts every `FirstLogonCommands` entry at the same time instead of waiting in `Order`, so don't make
  another command depend on this one.
- Windows Setup keeps a copy of the answer file in `%WINDIR%\Panther`. Keep passwords and product keys out of it, or
  delete that copy after setup.
- If Smart App Control is On, it can block `Zeroframe.exe` here too.

After the first sign-in, carry on from step 6 above: restart, run `Zeroframe.exe checklist`, and run
`Zeroframe.exe plan` again once the GPU driver and your games are in.

## Sources

- [FirstLogonCommands](https://learn.microsoft.com/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-firstlogoncommands)
- [FirstLogonCommands SynchronousCommand CommandLine](https://learn.microsoft.com/windows-hardware/customize/desktop/unattend/microsoft-windows-shell-setup-firstlogoncommands-synchronouscommand-commandline)
- [Windows Setup automation overview](https://learn.microsoft.com/windows-hardware/manufacture/desktop/windows-setup-automation-overview):
  Autounattend.xml on removable media, the copy in `%WINDIR%\Panther` and sensitive data in it
- [Smart App Control](https://learn.microsoft.com/windows/apps/develop/smart-app-control/overview) and
  [What is Smart App Control?](https://support.microsoft.com/topic/what-is-smart-app-control-285ea03d-fa88-4d56-882e-6698afdb7003)
- [about_Execution_Policies](https://learn.microsoft.com/powershell/module/microsoft.powershell.core/about/about_execution_policies?view=powershell-5.1)
- [Get-PSDrive](https://learn.microsoft.com/powershell/module/microsoft.powershell.management/get-psdrive) and
  [Copy-Item](https://learn.microsoft.com/powershell/module/microsoft.powershell.management/copy-item)
