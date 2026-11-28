namespace Zeroframe.Core.Tests;

/// <summary>
/// Skills live in .agents/skills/&lt;name&gt;, which Codex and omp read; Claude Code reads only .claude/skills/&lt;name&gt;, so
/// each of those is a git symlink (mode 120000) to ../../.agents/skills/&lt;name&gt;. A checkout without symlink support
/// writes that link as a plain file holding the target, which counts too. A real folder there is a second copy that
/// drifts from the first.
/// </summary>
public class AgentSkillLinkTests
{
    private const string ClaudeSkills = ".claude/skills";
    private const string AgentSkills = ".agents/skills";

    [Fact]
    public void Every_claude_skill_entry_links_to_its_agents_skill()
    {
        var root = HostTests.RepoRoot();
        var folder = new DirectoryInfo(Path.Combine(root, ClaudeSkills));
        var problems = new List<string>();
        if (folder.Exists)
        {
            foreach (var entry in folder.EnumerateFileSystemInfos())
            {
                var path = $"{ClaudeSkills}/{entry.Name}";
                var target = $"../../{AgentSkills}/{entry.Name}";
                var link = LinkText(entry);
                if (link is null)
                    problems.Add($"{path} is a folder, not a link to {target}. {Recipe(entry.Name)}");
                else if (link != target)
                    problems.Add($"{path} links to {link}, not to {target}. {Recipe(entry.Name)}");
                else if (!File.Exists(Path.Combine(root, AgentSkills, entry.Name, "SKILL.md")))
                    problems.Add($"{path} links to {target}, which holds no SKILL.md.");
            }
        }

        Assert.True(problems.Count == 0, string.Join(Environment.NewLine, problems));
    }

    [Fact]
    public void Every_agents_skill_has_its_claude_entry()
    {
        var root = HostTests.RepoRoot();
        var folder = new DirectoryInfo(Path.Combine(root, AgentSkills));
        var problems = new List<string>();
        if (folder.Exists)
        {
            foreach (var skill in folder.EnumerateDirectories().Where(d => File.Exists(Path.Combine(d.FullName, "SKILL.md"))))
            {
                var entry = Path.Combine(root, ClaudeSkills, skill.Name);
                if (!File.Exists(entry) && !Directory.Exists(entry))
                    problems.Add($"{AgentSkills}/{skill.Name} has no {ClaudeSkills}/{skill.Name} link, so Claude Code doesn't find it. {Recipe(skill.Name)}");
            }
        }

        Assert.True(problems.Count == 0, string.Join(Environment.NewLine, problems));
    }

    /// <summary>The target of a symlink with / separators, the text of a plain-file link, or null for a folder.</summary>
    private static string? LinkText(FileSystemInfo entry)
    {
        if (entry.LinkTarget is { } target)
            return target.Replace('\\', '/');
        return entry is FileInfo file ? File.ReadAllText(file.FullName) : null;
    }

    private static string Recipe(string name) =>
        $"Keep the skill in {AgentSkills}/{name} and record the link in git (Git Bash, from the repository root; skip the git mv when the skill is already there): "
        + $"mkdir -p {AgentSkills}; git mv {ClaudeSkills}/{name} {AgentSkills}/{name}; "
        + $"blob=$(printf '%s' \"../../{AgentSkills}/{name}\" | git hash-object -w --stdin); "
        + $"git update-index --add --cacheinfo \"120000,$blob,{ClaudeSkills}/{name}\"; "
        + $"git checkout -- {ClaudeSkills}/{name}";
}
