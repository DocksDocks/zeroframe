namespace Zeroframe.Cli;

/// <summary>Bad command-line input; reported with exit code 2.</summary>
internal sealed class UsageException(string message, IReadOnlyList<string>? lines = null) : Exception(message)
{
    public IReadOnlyList<string>? Lines { get; } = lines;
}

/// <summary>The command needs an elevated terminal; reported with exit code 1.</summary>
internal sealed class NeedsAdminException() : Exception("This command needs admin rights.");

/// <summary>
/// A verb, its positional arguments and its --options. Option values may be repeated or comma-separated: "--include a,b"
/// equals "--include a --include b". The value of a file option is one path, which stays whole.
/// </summary>
internal sealed class CommandLine
{
    private static readonly HashSet<string> ValueOptions = new(StringComparer.Ordinal)
    {
        "profile", "include", "exclude", "tweak", "tier", "category", "profiles", "fix", "account", "html", "done", "undone", "nip",
    };

    /// <summary>
    /// The value options that name a file. A path can hold a comma, and a space at its start, so the value stays whole. A token
    /// that starts with "--" is the next option, not the file: "--nip --yes" has no file, and "--nip=--yes" names one.
    /// </summary>
    private static readonly HashSet<string> FileOptions = new(StringComparer.Ordinal)
    {
        "profile", "html", "nip",
    };

    private static readonly HashSet<string> FlagOptions = new(StringComparer.Ordinal)
    {
        "yes", "dry-run", "no-restore-point", "all", "reset", "restart", "new-users", "stdio",
    };

    private readonly Dictionary<string, List<string>> _values = new(StringComparer.Ordinal);
    private readonly HashSet<string> _flags = new(StringComparer.Ordinal);

    private CommandLine(string verb) => Verb = verb;

    public string Verb { get; }

    public List<string> Positional { get; } = [];

    public static CommandLine Parse(string[] args)
    {
        var line = new CommandLine(args.Length > 0 ? args[0].ToLowerInvariant() : "help");
        for (var i = 1; i < args.Length; i++)
        {
            var arg = args[i];
            if (!arg.StartsWith("--", StringComparison.Ordinal))
            {
                line.Positional.Add(arg);
                continue;
            }

            var name = arg[2..];
            string? value = null;
            if (name.IndexOf('=') is var equals and >= 0)
            {
                value = name[(equals + 1)..];
                name = name[..equals];
            }

            if (FlagOptions.Contains(name) && value is null)
            {
                line._flags.Add(name);
                continue;
            }
            if (!ValueOptions.Contains(name))
                throw new UsageException($"Unknown option --{name}.");
            if (value is null)
            {
                if (i + 1 >= args.Length || (FileOptions.Contains(name) && args[i + 1].StartsWith("--", StringComparison.Ordinal)))
                    throw new UsageException($"--{name} needs a value.");
                value = args[++i];
            }

            if (!line._values.TryGetValue(name, out var list))
                line._values[name] = list = [];
            if (!FileOptions.Contains(name))
                list.AddRange(value.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries));
            else if (!string.IsNullOrWhiteSpace(value))
                list.Add(value);
            else
                throw new UsageException($"--{name} needs a value.");
        }
        return line;
    }

    /// <summary>Rejects options the current verb doesn't take, so typos don't pass silently.</summary>
    public void Allow(params string[] names)
    {
        foreach (var name in _values.Keys.Concat(_flags).Where(n => !names.Contains(n)))
            throw new UsageException($"\"{Verb}\" doesn't take --{name}.");
    }

    public void ExpectPositional(int count, string usage)
    {
        if (Positional.Count != count)
            throw new UsageException($"Usage: zeroframe {usage}");
    }

    public bool Has(string flag) => _flags.Contains(flag);

    public IReadOnlyList<string> Values(string option) => _values.TryGetValue(option, out var list) ? list : [];

    public string? Value(string option) => Values(option) switch
    {
        [] => null,
        [var single] => single,
        _ => throw new UsageException($"--{option} takes one value."),
    };

    public static string Quote(string arg) => arg.Contains(' ') ? $"\"{arg}\"" : arg;
}
