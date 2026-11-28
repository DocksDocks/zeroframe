using System.Text.Json;
using System.Text.Json.Serialization;
using Zeroframe.Core.Drift;
using Zeroframe.Core.Sessions;

namespace Zeroframe.Core.Ipc;

/// <summary>
/// The pipe's JSON, generated at build time (System.Text.Json source generation, metadata mode, which polymorphism needs:
/// https://learn.microsoft.com/en-us/dotnet/standard/serialization/system-text-json/polymorphism). Strict on what it reads:
/// a member no message has, a missing constructor value, a null where none is allowed, a number as a string, an enum as a
/// number or a "type" that isn't the object's first member are all errors.
/// </summary>
[JsonSourceGenerationOptions(
    PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase,
    UnmappedMemberHandling = JsonUnmappedMemberHandling.Disallow,
    RespectNullableAnnotations = true,
    RespectRequiredConstructorParameters = true,
    NumberHandling = JsonNumberHandling.Strict,
    MaxDepth = IpcJson.MaxDepth,
    Converters =
    [
        typeof(IpcEnumConverter<ClientKind>), typeof(IpcEnumConverter<StopReason>), typeof(IpcEnumConverter<TrayOutcome>),
        typeof(IpcEnumConverter<SessionPhase>), typeof(IpcEnumConverter<SessionStepState>), typeof(IpcEnumConverter<SessionEndReason>),
        typeof(IpcEnumConverter<UpdatePauseTestResult>), typeof(IpcEnumConverter<DriftAction>),
    ])]
[JsonSerializable(typeof(ClientMessage))]
[JsonSerializable(typeof(ServiceMessage))]
public sealed partial class IpcJson : JsonSerializerContext
{
    /// <summary>A message nests a few objects deep at most (status → session → steps → step).</summary>
    public const int MaxDepth = 8;
}

/// <summary>An enum as its camelCase name, e.g. <c>leftAsIs</c>; a number is refused.</summary>
public sealed class IpcEnumConverter<T>() : JsonStringEnumConverter<T>(JsonNamingPolicy.CamelCase, allowIntegerValues: false)
    where T : struct, Enum;
