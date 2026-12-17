namespace PartsConverter;

internal static class W12cR2Parts
{
    internal static void BuildAndPublish(string output, IEnumerable<string> names, Action<string> build,
        bool overwrite = true)
    {
        string[] files = names.ToArray();
        Directory.CreateDirectory(output);
        if (!overwrite && files.Any(name => File.Exists(Path.Combine(output, name))))
            throw new IOException($"A destination package already exists in {output}.");

        // File.Replace requires the same volume. Preserve rollback files if restoration fails.
        var stage = Directory.CreateDirectory(Path.Combine(output, $".parts-stage-{Guid.NewGuid():N}"));
        var installed = new List<(string Destination, string? Previous)>();
        bool cleanup = true;
        try
        {
            build(stage.FullName);
            foreach (string name in files)
            {
                string src = Path.Combine(stage.FullName, name);
                string dst = Path.Combine(output, name);
                if (overwrite && File.Exists(dst))
                {
                    string previous = Path.Combine(stage.FullName, name + ".previous");
                    File.Replace(src, dst, previous);
                    installed.Add((dst, previous));
                }
                else
                {
                    File.Move(src, dst);
                    installed.Add((dst, null));
                }
            }
        }
        catch
        {
            cleanup = false;
            foreach (var (dst, previous) in Enumerable.Reverse(installed))
            {
                if (previous is null)
                    File.Delete(dst);
                else
                    File.Replace(previous, dst, null);
            }
            cleanup = true;
            throw;
        }
        finally
        {
            if (cleanup)
                stage.Delete(recursive: true);
        }
    }
}
