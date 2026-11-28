using System.IO;
using Zeroframe.Host;

namespace Zeroframe.App;

/// <summary>Where the window loads the UI from.</summary>
/// <param name="Start">The first page; its origin is the only one messages and navigations are trusted from.</param>
/// <param name="Folder">The folder mapped to <see cref="AppOrigin.HostName"/>; null for a server.</param>
/// <param name="Missing">What the error panel says when the UI doesn't load.</param>
internal sealed record UiSource(Uri Start, string? Folder, string Missing)
{
    /// <summary>The start page's file; null for a server.</summary>
    public string? StartFile => Folder is null ? null : Path.Combine(Folder, "index.html");

    public override string ToString() => Folder is null ? Start.AbsoluteUri : $"{Start.AbsoluteUri} from {Folder}";

    /// <summary>The built UI in the "ui" folder next to the exe. The virtual host has no default document: name the file.</summary>
    public static UiSource Packaged() =>
        new(new Uri(AppOrigin.Release, "index.html"), Path.Combine(AppContext.BaseDirectory, "ui"),
            "Some of Zeroframe's files are missing. Install Zeroframe again.");

#if DEBUG
    /// <summary>The Vite dev server, started separately.</summary>
    public static UiSource DevServer() =>
        new(new Uri("http://localhost:5173/"), null, "Start the UI dev server: bun run --cwd ui dev");

    /// <summary>The repository's ui/dist on the Release virtual host, so the built UI and its CSP run without the elevated build.</summary>
    public static UiSource RepoDist()
    {
        var folder = new DirectoryInfo(AppContext.BaseDirectory);
        while (folder is not null && !File.Exists(Path.Combine(folder.FullName, "Zeroframe.slnx")))
            folder = folder.Parent;
        var dist = Path.Combine(folder?.FullName ?? AppContext.BaseDirectory, "ui", "dist");
        return new(new Uri(AppOrigin.Release, "index.html"), dist, "Build the UI first: bun run --cwd ui build");
    }
#endif
}
