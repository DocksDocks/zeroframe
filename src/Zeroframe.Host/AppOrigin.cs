namespace Zeroframe.Host;

/// <summary>
/// Where the window serves the UI from, and the check every web message and navigation passes. WebView2 reports the
/// whole document URL, hash route included, so only the scheme, host and port are compared.
/// </summary>
public static class AppOrigin
{
    /// <summary>The virtual host mapped to the UI's folder. .example is reserved (RFC 6761), so no real site has it.</summary>
    public const string HostName = "app.zeroframe.example";

    /// <summary>The packaged UI's origin.</summary>
    public static readonly Uri Release = new($"https://{HostName}/");

    /// <summary>True when <paramref name="source"/> is an absolute URL on the same origin as <paramref name="expected"/>.</summary>
    public static bool IsTrusted(Uri expected, string? source) =>
        Uri.TryCreate(source, UriKind.Absolute, out var uri)
        && string.Equals(uri.Scheme, expected.Scheme, StringComparison.OrdinalIgnoreCase)
        && string.Equals(uri.IdnHost, expected.IdnHost, StringComparison.OrdinalIgnoreCase)
        && uri.Port == expected.Port;
}
