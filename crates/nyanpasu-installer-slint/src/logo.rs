//! The finished page's logo, animated by Windows.UI.Composition over the window.
//!
//! The software renderer can neither rotate nor blur, and redraws the whole window for every
//! animated frame. DWM composes and animates the logo instead, so the process draws nothing per
//! frame: the page only keeps an empty slot where the logo sits and takes its clicks and keys.
//! The logo is rasterized once with resvg into a composition surface. The curves and timings are
//! those of clash-nyanpasu's `animated-logo.tsx`, and the colours those of its `logo-colorized`
//! style with the default theme colour. Needs Windows 10 1803 (DesktopWindowTarget).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Mutex,
    time::Duration,
};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::{
    Foundation::{IPropertyValue, PropertyValue, Size, TimeSpan},
    Graphics::{
        DirectX::{DirectXAlphaMode, DirectXPixelFormat},
        Effects::{
            IGraphicsEffect, IGraphicsEffect_Impl, IGraphicsEffectSource,
            IGraphicsEffectSource_Impl,
        },
    },
    System::DispatcherQueueController,
    UI::Composition::{
        AnimationIterationBehavior, CompositionDrawingSurface, CompositionEasingFunction,
        CompositionEffectBrush, CompositionEffectSourceParameter, CompositionGraphicsDevice,
        CompositionStretch, CompositionSurfaceBrush, Compositor, ContainerVisual,
        Desktop::DesktopWindowTarget, KeyFrameAnimation, ScalarKeyFrameAnimation, SpriteVisual,
        Vector3KeyFrameAnimation,
    },
    Win32::{
        Foundation::{E_INVALIDARG, HMODULE, HWND, POINT},
        Graphics::{
            Direct2D::{
                CLSID_D2D1GaussianBlur,
                Common::{
                    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F,
                    D2D1_PIXEL_FORMAT,
                },
                D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_LINEAR,
                D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
            },
            Direct3D::D3D_DRIVER_TYPE_WARP,
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                ID3D11Device,
            },
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice},
        },
        System::WinRT::{
            Composition::{
                ICompositionDrawingSurfaceInterop, ICompositorDesktopInterop, ICompositorInterop,
            },
            CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
            Graphics::Direct2D::{
                GRAPHICS_EFFECT_PROPERTY_MAPPING, GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT,
                IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl,
            },
        },
    },
};
use windows_core::{HSTRING, Interface, PCWSTR, Result, implement};
use windows_numerics::{Vector2, Vector3};

const LOGO_SVG: &str = include_str!("../ui/logo.svg");
/// The SVG's own fills, which `logo-colorized` replaces.
const ELEMENT_FILL: &str = "fill: #000000;";
const BACKGROUND_FILL: &str = "fill=\"#ffffff\"";
/// `primary` and `surface`, or `on-primary` and `on-surface` when dark, of the Material scheme
/// clash-nyanpasu derives from its default theme colour #3e64a7.
const LIGHT: (&str, &str) = ("#2f5da8", "#fefbff");
const DARK: (&str, &str) = ("#002f68", "#e3e2e6");

const FAST_SPRING: [f32; 4] = [0.22, 1.0, 0.36, 1.0];
const DRAMATIC_PRESENT: [f32; 4] = [0.2, 0.8, 0.2, 1.0];
const GENTLE_SYMMETRIC_S_CURVE: [f32; 4] = [0.45, 0.05, 0.55, 0.95];
const SHAKE: [f32; 4] = [0.1, 0.8, 0.2, 1.0];
/// CSS `blur(10px)` at the start of the entrance: the standard deviation, in logical pixels.
const ENTRANCE_BLUR: f32 = 10.0;

/// Where the page keeps the logo, in logical pixels, and the scheme it is drawn for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Slot {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub dark: bool,
}

/// The logo of one window: shown, moved and taken away as the page reports its slot.
#[derive(Default)]
pub(crate) struct ComposedLogo {
    composer: RefCell<Option<Composer>>,
    logo: RefCell<Option<Rc<Logo>>>,
    slot: Cell<Option<Slot>>,
}

impl ComposedLogo {
    /// Shows the logo in `slot`, or takes it away with `None`. It enters as the page's
    /// logo does when it appears, follows a slot that moves, and is redrawn without the
    /// entrance when the slot's size or scheme changes.
    pub fn place(&self, window: &slint::Window, slot: Option<Slot>) -> Result<()> {
        let previous = self.slot.replace(slot);
        let Some(slot) = slot else {
            self.logo.take();
            return Ok(());
        };
        let scale = window.scale_factor();
        if let Some(logo) = self.logo.borrow().as_ref()
            && previous.is_some_and(|p| p.size == slot.size && p.dark == slot.dark)
        {
            return logo.move_to(slot.x * scale, slot.y * scale);
        }
        let entrance = self.logo.take().is_none();
        self.show(window, slot, entrance)
    }

    /// Redraws a shown logo for the window's new scale factor.
    pub fn rescale(&self, window: &slint::Window) -> Result<()> {
        let Some(slot) = self.slot.get() else {
            return Ok(());
        };
        self.logo.take();
        self.show(window, slot, false)
    }

    pub fn shake(&self) {
        if let Some(logo) = self.logo.borrow().as_ref() {
            let _ = logo.shake();
        }
    }

    fn show(&self, window: &slint::Window, slot: Slot, entrance: bool) -> Result<()> {
        let mut composer = self.composer.borrow_mut();
        if composer.is_none() {
            *composer = Some(Composer::new(hwnd(window)?)?);
        }
        let logo = composer.as_ref().expect("created above").logo(
            slot,
            window.scale_factor(),
            entrance,
        )?;
        *self.logo.borrow_mut() = Some(logo);
        Ok(())
    }
}

fn hwnd(window: &slint::Window) -> Result<HWND> {
    use i_slint_backend_winit::WinitWindowAccessor;
    window
        .with_winit_window(|window| match window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => Some(HWND(handle.hwnd.get() as _)),
            _ => None,
        })
        .flatten()
        .ok_or_else(|| windows_core::Error::new(E_INVALIDARG, "the window has no HWND yet"))
}

/// The window's composition tree, over everything Slint draws, and the device the logo is
/// drawn with.
struct Composer {
    _queue: DispatcherQueueController,
    _target: DesktopWindowTarget,
    compositor: Compositor,
    root: ContainerVisual,
    graphics: CompositionGraphicsDevice,
}

impl Composer {
    fn new(hwnd: HWND) -> Result<Self> {
        let queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })?
        };
        let compositor = Compositor::new()?;
        let target = unsafe {
            compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        };
        let root = compositor.CreateContainerVisual()?;
        target.SetRoot(&root)?;
        // WARP draws the logo once; a hardware device would only add its start-up time.
        let graphics = unsafe {
            let mut d3d: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
            let dxgi: IDXGIDevice = d3d.expect("created on success").cast()?;
            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let device: ID2D1Device = factory.CreateDevice(&dxgi)?;
            compositor
                .cast::<ICompositorInterop>()?
                .CreateGraphicsDevice(&device)?
        };
        Ok(Self {
            _queue: queue,
            _target: target,
            compositor,
            root,
            graphics,
        })
    }

    /// Puts a logo in `slot` and, with `entrance`, plays the entrance before the sway.
    fn logo(&self, slot: Slot, scale_factor: f32, entrance: bool) -> Result<Rc<Logo>> {
        let compositor = &self.compositor;
        let size = slot.size * scale_factor;
        // Room around the logo for the blur to spread into, at the scale it is drawn.
        let pad = (3.0 * ENTRANCE_BLUR * scale_factor).ceil();
        let full = size + 2.0 * pad;
        let center = Vector3 {
            X: full / 2.0,
            Y: full / 2.0,
            Z: 0.0,
        };
        let outer = compositor.CreateContainerVisual()?;
        outer.SetSize(Vector2 { X: full, Y: full })?;
        outer.SetCenterPoint(center)?;
        let inner = compositor.CreateSpriteVisual()?;
        inner.SetSize(Vector2 { X: full, Y: full })?;
        inner.SetCenterPoint(center)?;
        outer.Children()?.InsertAtTop(&inner)?;

        // Drawn at twice the size, so it stays sharp while a shake enlarges it.
        let surface = compositor.CreateSurfaceBrushWithSurface(&self.draw(
            full * 2.0,
            pad * 2.0,
            slot.dark,
        )?)?;
        surface.SetStretch(CompositionStretch::Fill)?;
        // Without effects (some remote sessions), the logo comes in without the blur.
        let blur = entrance
            .then(|| blur_brush(compositor, &surface).ok())
            .flatten();
        match &blur {
            Some(brush) => inner.SetBrush(brush)?,
            None => inner.SetBrush(&surface)?,
        }

        let logo = Rc::new(Logo {
            compositor: compositor.clone(),
            root: self.root.clone(),
            outer,
            inner,
            pad,
            intensity: Cell::new(0),
            direction: Cell::new(1.0),
            reset: slint::Timer::default(),
            resume: slint::Timer::default(),
        });
        logo.move_to(slot.x * scale_factor, slot.y * scale_factor)?;
        self.root.Children()?.InsertAtTop(&logo.outer)?;
        if !entrance {
            logo.start_sway(Duration::ZERO)?;
            return Ok(logo);
        }

        // Blur fade-in from twice the size, then the sway.
        let entrance = Duration::from_secs(1);
        logo.outer.SetOpacity(0.0)?;
        logo.outer.SetScale(splat(2.0))?;
        let opacity = logo.scalar(
            &[(0.0, 0.0, None), (1.0, 1.0, Some(DRAMATIC_PRESENT))],
            entrance,
        )?;
        logo.outer
            .StartAnimation(&HSTRING::from("Opacity"), &opacity)?;
        let scale = logo.vector(
            &[(0.0, 2.0, None), (1.0, 1.0, Some(DRAMATIC_PRESENT))],
            entrance,
        )?;
        logo.outer.StartAnimation(&HSTRING::from("Scale"), &scale)?;
        if let Some(brush) = blur {
            let deviation = ENTRANCE_BLUR * scale_factor;
            let unblur = logo.scalar(
                &[(0.0, deviation, None), (1.0, 0.0, Some(DRAMATIC_PRESENT))],
                entrance,
            )?;
            brush.StartAnimation(&HSTRING::from("Blur.BlurAmount"), &unblur)?;
        }
        logo.start_sway(entrance)?;
        Ok(logo)
    }

    /// A `full`-pixel square surface with the logo fitted inside a `pad` margin.
    fn draw(&self, full: f32, pad: f32, dark: bool) -> Result<CompositionDrawingSurface> {
        let fit = full - 2.0 * pad;
        let tree = resvg::usvg::Tree::from_str(&colorized(dark), &Default::default())
            .map_err(|e| windows_core::Error::new(E_INVALIDARG, e.to_string()))?;
        let svg = tree.size();
        let scale = (fit / svg.width()).min(fit / svg.height());
        let (width, height) = (
            (svg.width() * scale).round() as u32,
            (svg.height() * scale).round() as u32,
        );
        let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
            .ok_or_else(|| windows_core::Error::new(E_INVALIDARG, "empty logo"))?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        // tiny-skia is premultiplied RGBA; D2D wants premultiplied BGRA.
        let mut pixels = pixmap.take();
        pixels
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p.swap(0, 2));

        let surface = self.graphics.CreateDrawingSurface(
            Size {
                Width: full,
                Height: full,
            },
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            DirectXAlphaMode::Premultiplied,
        )?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        unsafe {
            let mut offset = POINT::default();
            let context: ID2D1DeviceContext = interop.BeginDraw(None, &mut offset)?;
            context.Clear(Some(&D2D1_COLOR_F::default()));
            let bitmap = context.CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(pixels.as_ptr().cast()),
                width * 4,
                &D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                },
            );
            let bitmap = match bitmap {
                Ok(bitmap) => bitmap,
                Err(error) => {
                    let _ = interop.EndDraw();
                    return Err(error);
                }
            };
            let left = offset.x as f32 + (full - width as f32) / 2.0;
            let top = offset.y as f32 + (full - height as f32) / 2.0;
            context.DrawBitmap(
                &bitmap,
                Some(&D2D_RECT_F {
                    left,
                    top,
                    right: left + width as f32,
                    bottom: top + height as f32,
                }),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
            interop.EndDraw()?;
        }
        Ok(surface)
    }
}

/// The logo SVG in the scheme's colours.
fn colorized(dark: bool) -> String {
    let (element, background) = if dark { DARK } else { LIGHT };
    LOGO_SVG
        .replacen(ELEMENT_FILL, &format!("fill: {element};"), 1)
        .replacen(BACKGROUND_FILL, &format!("fill=\"{background}\""), 1)
}

/// One showing of the logo, with its click state; taken off the window when dropped.
struct Logo {
    compositor: Compositor,
    root: ContainerVisual,
    /// Entrance and click shake, as motion's controls do.
    outer: ContainerVisual,
    /// The sway, as the Web Animation does.
    inner: SpriteVisual,
    /// The blur's margin around the slot, in physical pixels.
    pad: f32,
    intensity: Cell<u32>,
    direction: Cell<f32>,
    reset: slint::Timer,
    resume: slint::Timer,
}

impl Drop for Logo {
    fn drop(&mut self) {
        if let Ok(children) = self.root.Children() {
            let _ = children.Remove(&self.outer);
        }
    }
}

impl Logo {
    /// Puts the logo's top-left at `(x, y)`, in physical pixels.
    fn move_to(&self, x: f32, y: f32) -> Result<()> {
        self.outer.SetOffset(Vector3 {
            X: x - self.pad,
            Y: y - self.pad,
            Z: 0.0,
        })
    }

    /// A click shakes harder the more often it comes, alternating direction; a second
    /// without one settles the logo and resumes the sway.
    fn shake(self: &Rc<Self>) -> Result<()> {
        let intensity = (self.intensity.get() + 1).min(12);
        self.intensity.set(intensity);
        let d = self.direction.get();
        self.direction.set(-d);
        let amp = 4.0 + (intensity as f32).powf(1.4) * 0.8;
        let scale = 1.0 + ((intensity as f32).powf(1.3) * 0.03).min(0.75);

        self.stop_sway()?;
        let half_second = Duration::from_millis(500);
        let keys = [-amp * d, amp * d, -amp * 0.8 * d, amp * 0.8 * d, 0.0];
        let rotation: Vec<_> = keys
            .iter()
            .enumerate()
            .map(|(i, &v)| (i as f32 / 4.0, v, (i > 0).then_some(SHAKE)))
            .collect();
        self.outer.StartAnimation(
            &HSTRING::from("RotationAngleInDegrees"),
            &self.scalar(&rotation, half_second)?,
        )?;
        self.outer.StartAnimation(
            &HSTRING::from("Scale"),
            &self.vector_from_current(scale, None, half_second)?,
        )?;

        let this = Rc::downgrade(self);
        self.reset.start(
            slint::TimerMode::SingleShot,
            Duration::from_secs(1),
            move || {
                if let Some(this) = this.upgrade() {
                    let _ = this.settle();
                }
            },
        );
        Ok(())
    }

    fn settle(self: &Rc<Self>) -> Result<()> {
        self.intensity.set(0);
        let duration = Duration::from_millis(400);
        self.outer.StartAnimation(
            &HSTRING::from("Scale"),
            &self.vector_from_current(1.0, Some(FAST_SPRING), duration)?,
        )?;
        let rotation = self.compositor.CreateScalarKeyFrameAnimation()?;
        rotation.InsertExpressionKeyFrame(0.0, &HSTRING::from("this.StartingValue"))?;
        rotation.InsertKeyFrameWithEasingFunction(1.0, 0.0, &self.ease(FAST_SPRING)?)?;
        rotation.SetDuration(duration.into())?;
        self.outer
            .StartAnimation(&HSTRING::from("RotationAngleInDegrees"), &rotation)?;
        let this = Rc::downgrade(self);
        self.resume
            .start(slint::TimerMode::SingleShot, duration, move || {
                if let Some(this) = this.upgrade()
                    && this.intensity.get() == 0
                {
                    let _ = this.start_sway(Duration::ZERO);
                }
            });
        Ok(())
    }

    fn start_sway(&self, delay: Duration) -> Result<()> {
        let period = Duration::from_millis(2400);
        let s = Some(GENTLE_SYMMETRIC_S_CURVE);
        let rotation = self.scalar(
            &[
                (0.0, 0.0, None),
                (0.25, 2.0, s),
                (0.5, 0.0, s),
                (0.75, -2.0, s),
                (1.0, 0.0, s),
            ],
            period,
        )?;
        let scale = self.vector(
            &[
                (0.0, 1.0, None),
                (0.25, 1.02, s),
                (0.5, 1.0, s),
                (0.75, 0.98, s),
                (1.0, 1.0, s),
            ],
            period,
        )?;
        for animation in [rotation.cast::<KeyFrameAnimation>()?, scale.cast()?] {
            animation.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
            animation.SetDelayTime(delay.into())?;
        }
        self.inner
            .StartAnimation(&HSTRING::from("RotationAngleInDegrees"), &rotation)?;
        self.inner.StartAnimation(&HSTRING::from("Scale"), &scale)
    }

    /// Like `Animation.cancel()`: the sway's transform goes away at once.
    fn stop_sway(&self) -> Result<()> {
        self.inner
            .StopAnimation(&HSTRING::from("RotationAngleInDegrees"))?;
        self.inner.StopAnimation(&HSTRING::from("Scale"))?;
        self.inner.SetRotationAngleInDegrees(0.0)?;
        self.inner.SetScale(splat(1.0))
    }

    fn ease(&self, [a, b, c, d]: [f32; 4]) -> Result<CompositionEasingFunction> {
        self.compositor
            .CreateCubicBezierEasingFunction(Vector2 { X: a, Y: b }, Vector2 { X: c, Y: d })?
            .cast()
    }

    /// Keyframes `(progress, value, easing of the segment ending there)`.
    fn scalar(
        &self,
        keys: &[(f32, f32, Option<[f32; 4]>)],
        duration: Duration,
    ) -> Result<ScalarKeyFrameAnimation> {
        let animation = self.compositor.CreateScalarKeyFrameAnimation()?;
        for &(progress, value, easing) in keys {
            match easing {
                Some(easing) => animation.InsertKeyFrameWithEasingFunction(
                    progress,
                    value,
                    &self.ease(easing)?,
                )?,
                None => animation.InsertKeyFrame(progress, value)?,
            }
        }
        animation.SetDuration(TimeSpan::from(duration))?;
        Ok(animation)
    }

    /// A uniform scale's keyframes, as in `scalar`.
    fn vector(
        &self,
        keys: &[(f32, f32, Option<[f32; 4]>)],
        duration: Duration,
    ) -> Result<Vector3KeyFrameAnimation> {
        let animation = self.compositor.CreateVector3KeyFrameAnimation()?;
        for &(progress, value, easing) in keys {
            match easing {
                Some(easing) => animation.InsertKeyFrameWithEasingFunction(
                    progress,
                    splat(value),
                    &self.ease(easing)?,
                )?,
                None => animation.InsertKeyFrame(progress, splat(value))?,
            }
        }
        animation.SetDuration(TimeSpan::from(duration))?;
        Ok(animation)
    }

    /// From wherever the scale is now to `value`; linear without an easing, as motion's
    /// default.
    fn vector_from_current(
        &self,
        value: f32,
        easing: Option<[f32; 4]>,
        duration: Duration,
    ) -> Result<Vector3KeyFrameAnimation> {
        let animation = self.compositor.CreateVector3KeyFrameAnimation()?;
        animation.InsertExpressionKeyFrame(0.0, &HSTRING::from("this.StartingValue"))?;
        let easing: CompositionEasingFunction = match easing {
            Some(easing) => self.ease(easing)?,
            None => self.compositor.CreateLinearEasingFunction()?.cast()?,
        };
        animation.InsertKeyFrameWithEasingFunction(1.0, splat(value), &easing)?;
        animation.SetDuration(TimeSpan::from(duration))?;
        Ok(animation)
    }
}

fn splat(v: f32) -> Vector3 {
    Vector3 { X: v, Y: v, Z: 1.0 }
}

/// D2D1 Gaussian blur as a composition effect, with its standard deviation animatable as
/// `<name>.BlurAmount`.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct GaussianBlur {
    name: Mutex<HSTRING>,
    source: IGraphicsEffectSource,
}

impl IGraphicsEffect_Impl for GaussianBlur_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
    fn SetName(&self, name: &HSTRING) -> Result<()> {
        *self.name.lock().unwrap_or_else(|e| e.into_inner()) = name.clone();
        Ok(())
    }
}

impl IGraphicsEffectSource_Impl for GaussianBlur_Impl {}

impl IGraphicsEffectD2D1Interop_Impl for GaussianBlur_Impl {
    fn GetEffectId(&self) -> Result<windows_core::GUID> {
        Ok(CLSID_D2D1GaussianBlur)
    }
    fn GetNamedPropertyMapping(
        &self,
        name: &PCWSTR,
        index: *mut u32,
        mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        if unsafe { name.to_string() }.ok().as_deref() != Some("BlurAmount") {
            return Err(E_INVALIDARG.into());
        }
        // D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION
        unsafe {
            *index = 0;
            *mapping = GRAPHICS_EFFECT_PROPERTY_MAPPING_DIRECT;
        }
        Ok(())
    }
    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(3)
    }
    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        match index {
            0 => PropertyValue::CreateSingle(0.0)?.cast(),
            // D2D1_GAUSSIANBLUR_OPTIMIZATION_BALANCED
            1 => PropertyValue::CreateUInt32(1)?.cast(),
            // D2D1_BORDER_MODE_SOFT
            2 => PropertyValue::CreateUInt32(0)?.cast(),
            _ => Err(E_INVALIDARG.into()),
        }
    }
    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        if index == 0 {
            Ok(self.source.clone())
        } else {
            Err(E_INVALIDARG.into())
        }
    }
    fn GetSourceCount(&self) -> Result<u32> {
        Ok(1)
    }
}

/// `source` through the Gaussian blur, its deviation animatable as `Blur.BlurAmount`.
fn blur_brush(
    compositor: &Compositor,
    source: &CompositionSurfaceBrush,
) -> Result<CompositionEffectBrush> {
    let blur = GaussianBlur {
        name: Mutex::new(HSTRING::from("Blur")),
        source: CompositionEffectSourceParameter::Create(&HSTRING::from("source"))?.cast()?,
    };
    let effect: IGraphicsEffect = blur.into();
    let factory = compositor.CreateEffectFactoryWithProperties(
        &effect,
        &windows_collections::IIterable::<HSTRING>::from(vec![HSTRING::from("Blur.BlurAmount")]),
    )?;
    let brush = factory.CreateBrush()?;
    brush.SetSourceParameter(&HSTRING::from("source"), source)?;
    Ok(brush)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_fills_take_the_scheme_colours() {
        assert_eq!(LOGO_SVG.matches(ELEMENT_FILL).count(), 1);
        assert_eq!(LOGO_SVG.matches(BACKGROUND_FILL).count(), 1);
        for dark in [false, true] {
            let (element, background) = if dark { DARK } else { LIGHT };
            let svg = colorized(dark);
            assert!(svg.contains(&format!("fill: {element};")));
            assert!(svg.contains(&format!("fill=\"{background}\"")));
            resvg::usvg::Tree::from_str(&svg, &Default::default()).expect("still parses");
        }
    }
}
