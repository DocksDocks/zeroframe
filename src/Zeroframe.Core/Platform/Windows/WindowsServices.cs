using System.ComponentModel;
using System.Runtime.InteropServices;
using System.ServiceProcess;
using Zeroframe.Core.Model;

namespace Zeroframe.Core.Platform.Windows;

public sealed class WindowsServices(IRegistry registry) : IServices
{
    private static readonly TimeSpan Timeout = TimeSpan.FromSeconds(30);

    /// <summary>The value holding a service's start type, under <see cref="Key"/>; 2 is automatic.</summary>
    internal const string StartValue = ServiceRegistry.StartValue;

    /// <summary>1 makes an automatic start delayed; ChangeServiceConfig2 writes it for an automatic start type.</summary>
    internal const string DelayedValue = ServiceRegistry.DelayedValue;

    /// <summary>Where Windows keeps a service's configuration.</summary>
    internal static string Key(string name) => ServiceRegistry.Key(name);

    public ServiceState? Get(string name)
    {
        if (!TryReadStart(registry, name, out var start))
            return null;

        bool running;
        try
        {
            using var controller = new ServiceController(name);
            running = controller.Status is not ServiceControllerStatus.Stopped;
        }
        catch (InvalidOperationException)
        {
            return null; // registry key left behind by an uninstalled service
        }
        return new ServiceState(start, running);
    }

    /// <summary>
    /// Reads the start type in the registry key of the service: <see cref="StartValue"/>, and <see cref="DelayedValue"/> for
    /// an automatic start. False when the key holds no DWORD start value, as for a service that is not installed. The start
    /// type is null for a boot or a system start, which only drivers have.
    /// </summary>
    internal static bool TryReadStart(IRegistry registry, string name, out ServiceStart? start)
    {
        var key = Key(name);
        if (registry.Get(RegHive.HKLM, key, StartValue) is not { Kind: RegKind.Dword } startValue)
        {
            start = null;
            return false;
        }

        var delayed = registry.Get(RegHive.HKLM, key, DelayedValue) is { Kind: RegKind.Dword } d && (uint)d.ToNative() == 1;
        start = (uint)startValue.ToNative() switch
        {
            2 => delayed ? ServiceStart.AutomaticDelayed : ServiceStart.Automatic,
            3 => ServiceStart.Manual,
            4 => ServiceStart.Disabled,
            _ => null,
        };
        return true;
    }

    public void SetStart(string name, ServiceStart start)
    {
        var manager = NativeMethods.OpenSCManager(null, null, NativeMethods.ScManagerConnect);
        if (manager == 0)
            throw LastError($"open the service manager");
        try
        {
            var service = NativeMethods.OpenService(manager, name, NativeMethods.ServiceChangeConfig | NativeMethods.ServiceQueryConfig);
            if (service == 0)
                throw LastError($"open service {name}");
            try
            {
                var startType = start switch
                {
                    ServiceStart.Automatic or ServiceStart.AutomaticDelayed => 2u,
                    ServiceStart.Manual => 3u,
                    ServiceStart.Disabled => 4u,
                    _ => throw new ArgumentOutOfRangeException(nameof(start)),
                };
                if (!NativeMethods.ChangeServiceConfig(service, NativeMethods.ServiceNoChange, startType, NativeMethods.ServiceNoChange,
                        null, null, 0, null, null, null, null))
                    throw LastError($"change service {name}");

                if (startType == 2)
                {
                    var info = new NativeMethods.ServiceDelayedAutoStartInfo { DelayedAutostart = start == ServiceStart.AutomaticDelayed ? 1 : 0 };
                    if (!NativeMethods.ChangeServiceConfig2(service, NativeMethods.ServiceConfigDelayedAutoStartInfo, ref info))
                        throw LastError($"set delayed start for {name}");
                }
            }
            finally
            {
                NativeMethods.CloseServiceHandle(service);
            }
        }
        finally
        {
            NativeMethods.CloseServiceHandle(manager);
        }
    }

    public void Stop(string name)
    {
        using var controller = new ServiceController(name);
        if (controller.Status is ServiceControllerStatus.Stopped or ServiceControllerStatus.StopPending)
            return;
        controller.Stop(stopDependentServices: true);
        controller.WaitForStatus(ServiceControllerStatus.Stopped, Timeout);
    }

    public void Start(string name)
    {
        using var controller = new ServiceController(name);
        if (controller.Status is ServiceControllerStatus.Running or ServiceControllerStatus.StartPending)
            return;
        controller.Start();
        controller.WaitForStatus(ServiceControllerStatus.Running, Timeout);
    }

    public IReadOnlyList<string> RunningDependents(string name)
    {
        using var controller = new ServiceController(name);
        var names = new List<string>();
        foreach (var dependent in controller.DependentServices)
        {
            using (dependent)
            {
                if (dependent.Status is not ServiceControllerStatus.Stopped)
                    names.Add(dependent.ServiceName);
            }
        }
        return names;
    }

    private static Exception LastError(string action)
    {
        var error = Marshal.GetLastPInvokeError();
        return error == 5
            ? new UnauthorizedAccessException($"Couldn't {action}: access denied.")
            : new Win32Exception(error, $"Couldn't {action}: {new Win32Exception(error).Message}");
    }
}
