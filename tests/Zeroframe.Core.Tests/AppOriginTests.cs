using Zeroframe.Host;

namespace Zeroframe.Core.Tests;

public class AppOriginTests
{
    [Theory]
    [InlineData("https://app.zeroframe.example/index.html#/apps")]
    [InlineData("https://app.zeroframe.example/index.html")]
    [InlineData("https://app.zeroframe.example/")]
    [InlineData("https://APP.Zeroframe.example:443/index.html")]
    public void The_app_origin_is_trusted_whatever_the_path_and_route(string source)
    {
        Assert.True(AppOrigin.IsTrusted(AppOrigin.Release, source));
    }

    [Theory]
    [InlineData("https://other.example/index.html")]
    [InlineData("https://app.zeroframe.example:8443/index.html")]
    [InlineData("http://app.zeroframe.example/index.html")]
    [InlineData("https://app.zeroframe.example.evil.com/index.html")]
    [InlineData("https://evil.com/app.zeroframe.example/index.html")]
    [InlineData("about:blank")]
    [InlineData("file:///C:/Zeroframe/ui/index.html")]
    [InlineData("")]
    [InlineData("not a url")]
    [InlineData("https://")]
    [InlineData(null)]
    public void Anything_else_is_not(string? source)
    {
        Assert.False(AppOrigin.IsTrusted(AppOrigin.Release, source));
    }

    [Fact]
    public void The_port_is_part_of_the_dev_servers_origin()
    {
        var devServer = new Uri("http://localhost:5173/");

        Assert.True(AppOrigin.IsTrusted(devServer, "http://localhost:5173/#/optimize"));
        Assert.False(AppOrigin.IsTrusted(devServer, "http://localhost:5174/#/optimize"));
        Assert.False(AppOrigin.IsTrusted(devServer, "https://localhost:5173/"));
    }
}
