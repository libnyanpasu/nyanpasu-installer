using System;
using System.Linq;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Media.Effects;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Animation;
using System.Windows.Threading;

namespace PocWpf;

// The About logo (clash-nyanpasu animated-logo.tsx) with its curves and timings, blur included.
public partial class MainWindow : Window
{
    static readonly KeySpline DramaticPresent = new(0.2, 0.8, 0.2, 1);
    static readonly KeySpline FastSpring = new(0.22, 1, 0.36, 1);
    static readonly KeySpline GentleSCurve = new(0.45, 0.05, 0.55, 0.95);
    static readonly KeySpline ShakeEase = new(0.1, 0.8, 0.2, 1);

    readonly DispatcherTimer reset = new() { Interval = TimeSpan.FromSeconds(1) };
    int intensity;
    double direction = 1;

    public MainWindow()
    {
        InitializeComponent();
        Layer.SetResourceReference(Border.BackgroundProperty, "LayerFillColorDefaultBrush");
        reset.Tick += (_, _) => Reset();
        Logo.Focusable = true;
        Logo.KeyDown += (_, e) =>
        {
            if (e.Key is Key.Enter or Key.Space)
            {
                e.Handled = true;
                Shake();
            }
        };
        if (!Environment.GetCommandLineArgs().Contains("--static"))
        {
            Loaded += (_, _) => Enter();
        }
    }

    static DoubleAnimationUsingKeyFrames Keys(KeySpline spline, double? start, params (double Seconds, double Value)[] keys)
    {
        var animation = new DoubleAnimationUsingKeyFrames();
        if (start is double value)
        {
            animation.KeyFrames.Add(new DiscreteDoubleKeyFrame(value, KeyTime.FromTimeSpan(TimeSpan.Zero)));
        }
        foreach (var (seconds, v) in keys)
        {
            animation.KeyFrames.Add(new SplineDoubleKeyFrame(v, KeyTime.FromTimeSpan(TimeSpan.FromSeconds(seconds)), spline));
        }
        return animation;
    }

    // Blur, fade and scale in from twice the size, then sway.
    void Enter()
    {
        Blur.BeginAnimation(BlurEffect.RadiusProperty, Keys(DramaticPresent, 10, (1, 0)));
        Logo.BeginAnimation(OpacityProperty, Keys(DramaticPresent, 0, (1, 1)));
        ShakeScale.BeginAnimation(ScaleTransform.ScaleYProperty, Keys(DramaticPresent, 2, (1, 1)));
        var scale = Keys(DramaticPresent, 2, (1, 1));
        scale.Completed += (_, _) =>
        {
            if (intensity == 0)
            {
                StartSway();
            }
        };
        ShakeScale.BeginAnimation(ScaleTransform.ScaleXProperty, scale);
    }

    void StartSway()
    {
        var rotate = Keys(GentleSCurve, 0, (0.6, 2), (1.2, 0), (1.8, -2), (2.4, 0));
        rotate.RepeatBehavior = RepeatBehavior.Forever;
        var scale = Keys(GentleSCurve, 1, (0.6, 1.02), (1.2, 1), (1.8, 0.98), (2.4, 1));
        scale.RepeatBehavior = RepeatBehavior.Forever;
        SwayRotate.BeginAnimation(RotateTransform.AngleProperty, rotate);
        SwayScale.BeginAnimation(ScaleTransform.ScaleXProperty, scale);
        SwayScale.BeginAnimation(ScaleTransform.ScaleYProperty, scale);
    }

    // Cancelling drops the sway at once, as Animation.cancel() does.
    void StopSway()
    {
        SwayRotate.BeginAnimation(RotateTransform.AngleProperty, null);
        SwayScale.BeginAnimation(ScaleTransform.ScaleXProperty, null);
        SwayScale.BeginAnimation(ScaleTransform.ScaleYProperty, null);
    }

    void OnLogoClick(object sender, MouseButtonEventArgs e)
    {
        Logo.Focus();
        Shake();
    }

    // Harder the more often it comes, alternating direction.
    void Shake()
    {
        intensity = Math.Min(12, intensity + 1);
        var d = direction;
        direction = -d;
        var amp = 4 + Math.Pow(intensity, 1.4) * 0.8;
        var scale = 1 + Math.Min(0.75, Math.Pow(intensity, 1.3) * 0.03);
        StopSway();
        ShakeRotate.BeginAnimation(RotateTransform.AngleProperty,
            Keys(ShakeEase, -amp * d, (0.125, amp * d), (0.25, -amp * 0.8 * d), (0.375, amp * 0.8 * d), (0.5, 0)));
        var grow = new DoubleAnimation(scale, TimeSpan.FromSeconds(0.5));
        ShakeScale.BeginAnimation(ScaleTransform.ScaleXProperty, grow);
        ShakeScale.BeginAnimation(ScaleTransform.ScaleYProperty, grow);
        reset.Stop();
        reset.Start();
    }

    void Reset()
    {
        reset.Stop();
        intensity = 0;
        var settle = Keys(FastSpring, null, (0.4, 1));
        ShakeScale.BeginAnimation(ScaleTransform.ScaleXProperty, settle);
        ShakeScale.BeginAnimation(ScaleTransform.ScaleYProperty, settle);
        var rotate = Keys(FastSpring, null, (0.4, 0));
        rotate.Completed += (_, _) =>
        {
            if (intensity == 0)
            {
                StartSway();
            }
        };
        ShakeRotate.BeginAnimation(RotateTransform.AngleProperty, rotate);
    }

    void OnFinish(object sender, RoutedEventArgs e) => Close();
}
