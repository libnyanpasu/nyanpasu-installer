using System;
using System.Windows;
using System.Windows.Media.Animation;

namespace PocWpf;

public partial class App : Application
{
    // `--fps N` raises WPF's default 60 fps animation cap, e.g. to the monitor's refresh rate as
    // Slint renders.
    protected override void OnStartup(StartupEventArgs e)
    {
        var i = Array.IndexOf(e.Args, "--fps");
        if (i >= 0 && i + 1 < e.Args.Length && int.TryParse(e.Args[i + 1], out var fps))
        {
            Timeline.DesiredFrameRateProperty.OverrideMetadata(
                typeof(Timeline), new FrameworkPropertyMetadata { DefaultValue = fps });
        }
        base.OnStartup(e);
    }
}
