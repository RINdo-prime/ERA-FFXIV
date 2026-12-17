switch (args.FirstOrDefault())
{
    case "--cleanroom-rig":
    case "--cleanroom-templates":
    case "--cleanroom-build":
        return AnibndPackerCli.TryRunCleanroom(args) ? 0 : 1;
    case "build-w14a-parts":
        return PartsConverterCli.Run(args);
    default:
        Console.Error.WriteLine("Usage: era-asset-pack --cleanroom-rig <er-game> <rig-dir>");
        Console.Error.WriteLine("       era-asset-pack --cleanroom-templates <er-game>");
        Console.Error.WriteLine("       era-asset-pack --cleanroom-build <er-game> <clip-manifest> <overlay>");
        Console.Error.WriteLine("       era-asset-pack build-w14a-parts <er-game> <ffxiv-root> <empty-output> --rig-dir <rig-dir>");
        return 1;
}
