//! The wgpu counterpart of d3d12-probe (report §11.6): the same steps a Slint wgpu renderer
//! takes on DX12, each logged and flushed before the next, so the last line in the log names
//! the step that took a Windows Sandbox VM down. Arguments: LOG [hwnd|visual].

use std::fs::File;
use std::io::Write;
use std::num::NonZeroIsize;

use raw_window_handle::{RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::w;

const SHADER: &str = "
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = array(vec2(-0.5, -0.5), vec2(0.5, -0.5), vec2(0.0, 0.5));
    return vec4(p[i], 0.0, 1.0);
}
@fragment fn fs() -> @location(0) vec4<f32> { return vec4(1.0, 0.5, 0.0, 1.0); }
";

fn main() {
    let mut args = std::env::args().skip(1);
    let mut log = File::create(args.next().unwrap_or_else(|| "wgpu-probe.log".into())).unwrap();
    let visual = args.next().as_deref() == Some("visual");
    let mut step = |name: &str| {
        writeln!(log, "{name}").unwrap();
        log.sync_all().unwrap();
    };

    step("instance");
    let mut options = wgpu::BackendOptions::default();
    if visual {
        options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        flags: wgpu::InstanceFlags::empty(),
        backend_options: options,
        memory_budget_thresholds: Default::default(),
        display: None,
    });
    step("enumerate adapters");
    for adapter in pollster::block_on(instance.enumerate_adapters(wgpu::Backends::DX12)) {
        let info = adapter.get_info();
        step(&format!("  {} ({:?})", info.name, info.device_type));
    }

    step("window");
    let hwnd = unsafe {
        unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        let module = GetModuleHandleW(None).unwrap();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: w!("wgpuprobe"), ..Default::default() });
        CreateWindowExW(WINDOW_EX_STYLE(0), w!("wgpuprobe"), w!("wgpu probe"), WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 640, 480, None, None, Some(module.into()), None).unwrap()
    };
    step("surface");
    let surface = unsafe {
        instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(RawDisplayHandle::Windows(WindowsDisplayHandle::new())),
                raw_window_handle: RawWindowHandle::Win32(Win32WindowHandle::new(NonZeroIsize::new(hwnd.0 as isize).unwrap())),
            })
            .unwrap()
    };
    step("request adapter");
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        compatible_surface: Some(&surface),
        ..Default::default()
    }))
    .unwrap();
    step(&format!("  {}", adapter.get_info().name));
    step("request device (adapter limits, all features)");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() - wgpu::Features::all_experimental_mask(),
        required_limits: adapter.limits(),
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }))
    .unwrap();
    step("configure surface");
    let mut config = surface.get_default_config(&adapter, 640, 480).unwrap();
    config.present_mode = wgpu::PresentMode::AutoVsync;
    surface.configure(&device, &config);
    step("shader module");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
    step("render pipeline");
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: None,
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(config.format.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    for frame in 0..3 {
        step(&format!("frame {frame}: acquire"));
        let texture = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            other => panic!("{other:?}"),
        };
        let view = texture.texture.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.draw(0..3, 0..1);
        }
        step(&format!("frame {frame}: submit"));
        queue.submit([encoder.finish()]);
        step(&format!("frame {frame}: present"));
        queue.present(texture);
    }
    step("done");
}
