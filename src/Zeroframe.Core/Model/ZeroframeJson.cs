using System.Text.Json;
using System.Text.Json.Serialization;

namespace Zeroframe.Core.Model;

public static class ZeroframeJson
{
    public static JsonSerializerOptions Options { get; } = Create(writeIndented: true);

    public static readonly JsonSerializerOptions CompactOptions = Create(writeIndented: false);

    private static JsonSerializerOptions Create(bool writeIndented)
    {
        var options = new JsonSerializerOptions(JsonSerializerDefaults.Web)
        {
            AllowOutOfOrderMetadataProperties = true,
            ReadCommentHandling = JsonCommentHandling.Skip,
            AllowTrailingCommas = true,
            WriteIndented = writeIndented,
            // Nulls are written, not skipped: snapshot records take them as constructor parameters,
            // which RespectRequiredConstructorParameters requires to be present ("value was absent").
            RespectRequiredConstructorParameters = true,
            RespectNullableAnnotations = true,
        };
        options.Converters.Add(new JsonStringEnumConverter(JsonNamingPolicy.CamelCase));
        options.MakeReadOnly(populateMissingResolver: true);
        return options;
    }
}
