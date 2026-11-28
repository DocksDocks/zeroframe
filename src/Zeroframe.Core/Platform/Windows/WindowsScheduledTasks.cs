using System.Runtime.InteropServices;

namespace Zeroframe.Core.Platform.Windows;

/// <summary>Task Scheduler 2.0 through its scripting COM object ("Schedule.Service").</summary>
public sealed class WindowsScheduledTasks : IScheduledTasks
{
    private const int FileNotFound = unchecked((int)0x80070002);
    private const int PathNotFound = unchecked((int)0x80070003);
    private const int AccessDenied = unchecked((int)0x80070005);

    private dynamic? _service;

    public bool? GetEnabled(string path)
    {
        var task = Find(path);
        return task is null ? null : (bool)task.Enabled;
    }

    public void SetEnabled(string path, bool enabled)
    {
        var task = Find(path) ?? throw new InvalidOperationException($"Task {path} not found.");
        Call(() => task.Enabled = enabled);
        // Not documented as persisted for every task type, so confirm it stuck.
        if (GetEnabled(path) != enabled)
            throw new InvalidOperationException($"Task {path} didn't keep the new state.");
    }

    private dynamic? Find(string path)
    {
        var split = path.LastIndexOf('\\');
        if (split < 0 || split == path.Length - 1)
            throw new ArgumentException($"Task path must look like \\Folder\\Name: {path}", nameof(path));
        var folderPath = split == 0 ? @"\" : path[..split];
        var name = path[(split + 1)..];
        try
        {
            dynamic folder = Service().GetFolder(folderPath);
            return folder.GetTask(name);
        }
        catch (Exception e) when (e.HResult is FileNotFound or PathNotFound)
        {
            return null;
        }
        catch (Exception e) when (e.HResult == AccessDenied)
        {
            throw new UnauthorizedAccessException($"Access denied reading task {path}.", e);
        }
    }

    private dynamic Service()
    {
        if (_service is null)
        {
            var type = Type.GetTypeFromProgID("Schedule.Service", throwOnError: true)!;
            dynamic service = Activator.CreateInstance(type)!;
            service.Connect();
            _service = service;
        }
        return _service;
    }

    private static void Call(Action action)
    {
        try
        {
            action();
        }
        catch (COMException e) when (e.HResult == AccessDenied)
        {
            throw new UnauthorizedAccessException(e.Message, e);
        }
    }
}
