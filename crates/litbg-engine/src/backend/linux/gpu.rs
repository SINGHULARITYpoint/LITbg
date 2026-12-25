//! Draws decoded pictures into the wallpaper surfaces with Vulkan.
//!
//! GStreamer's Vulkan decoders leave every picture in an image on the graphics card. This reads that
//! image directly, turns it into screen colours and shows it, in one small drawing pass per screen,
//! so no frame ever passes through main memory. (GStreamer has a `vulkansink`, but its colour
//! converter crashes on pictures that come from its own decoders, last seen in 1.28.9.)
//!
//! GStreamer's Vulkan library is loaded while running, because older systems lack parts of it. The
//! struct layouts below are the public ones from `gst/vulkan/*.h`.

use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;

use ash::vk;
use gstreamer as gst;
use gstreamer::glib;
use gstreamer_video as gst_video;
use glib::translate::ToGlibPtr;

type Object = *mut c_void;
type GError = *mut *mut glib::ffi::GError;
type GBool = glib::ffi::gboolean;

#[repr(C)]
struct RawInstance {
    parent: gst::ffi::GstObject,
    instance: vk::Instance,
}
#[repr(C)]
struct RawDevice {
    parent: gst::ffi::GstObject,
    instance: Object,
    physical_device: Object,
    device: vk::Device,
}
#[repr(C)]
struct RawQueue {
    parent: gst::ffi::GstObject,
    device: Object,
    queue: vk::Queue,
    family: u32,
    index: u32,
}
#[repr(C)]
struct RawOperation {
    parent: gst::ffi::GstObject,
    cmd_buf: *mut RawCommandBuffer,
}
#[repr(C)]
struct RawCommandBuffer {
    parent: gst::ffi::GstMiniObject,
    cmd: vk::CommandBuffer,
}
#[repr(C)]
struct RawImageMemory {
    parent: gst::ffi::GstMemory,
    device: Object,
    image: vk::Image,
    vk_mem: Object,
    create_info: vk::ImageCreateInfo<'static>,
}

macro_rules! library {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        /// The functions used from libgstvulkan.
        #[derive(Clone, Copy)]
        struct Api { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)* }
        impl Api {
            fn load() -> Option<Self> {
                // SAFETY: the names and signatures are those of the library's public headers.
                unsafe {
                    let lib = open_library(c"libgstvulkan-1.0.so.0")?;
                    Some(Self { $($name: {
                        let f = libc::dlsym(lib, concat!(stringify!($name), "\0").as_ptr().cast());
                        if f.is_null() {
                            return None;
                        }
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(f)
                    },)* })
                }
            }
        }
    };
}
library! {
    gst_vulkan_instance_new: fn() -> Object;
    gst_vulkan_instance_fill_info: fn(Object, GError) -> GBool;
    gst_vulkan_instance_enable_extension: fn(Object, *const c_char) -> GBool;
    gst_vulkan_instance_open: fn(Object, GError) -> GBool;
    gst_vulkan_device_new_with_index: fn(Object, u32) -> Object;
    gst_vulkan_device_enable_extension: fn(Object, *const c_char) -> GBool;
    gst_vulkan_device_open: fn(Object, GError) -> GBool;
    gst_vulkan_device_get_physical_device: fn(Object) -> vk::PhysicalDevice;
    gst_vulkan_device_select_queue: fn(Object, u32) -> Object;
    gst_vulkan_queue_create_command_pool: fn(Object, GError) -> Object;
    gst_vulkan_queue_submit_lock: fn(Object);
    gst_vulkan_queue_submit_unlock: fn(Object);
    gst_vulkan_operation_new: fn(Object) -> Object;
    gst_vulkan_operation_begin: fn(Object, GError) -> GBool;
    gst_vulkan_operation_end: fn(Object, GError) -> GBool;
    gst_vulkan_operation_wait: fn(Object) -> GBool;
    gst_vulkan_operation_reset: fn(Object);
    gst_vulkan_operation_use_sync2: fn(Object) -> GBool;
    gst_vulkan_operation_add_dependency_frame: fn(Object, *mut gst::ffi::GstBuffer, u64, u64) -> GBool;
    gst_vulkan_operation_add_frame_barrier: fn(Object, *mut gst::ffi::GstBuffer, u64, u64, u64, vk::ImageLayout, Object) -> GBool;
    gst_vulkan_operation_retrieve_image_barriers: fn(Object) -> *mut glib::ffi::GArray;
    gst_vulkan_operation_pipeline_barrier2: fn(Object, *const vk::DependencyInfo<'static>) -> GBool;
    gst_is_vulkan_image_memory: fn(*mut gst::ffi::GstMemory) -> GBool;
    gst_context_set_vulkan_instance: fn(*mut gst::ffi::GstContext, Object);
    gst_context_set_vulkan_device: fn(*mut gst::ffi::GstContext, Object);
}

unsafe fn open_library(name: &CStr) -> Option<*mut c_void> {
    // SAFETY: a system library with ordinary constructors. It is never closed again.
    let lib = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    (!lib.is_null()).then_some(lib)
}

/// A GObject we hold one reference to.
struct Held(Object);
// SAFETY: GObject reference counts are atomic, and GStreamer's objects are made to be shared.
unsafe impl Send for Held {}
unsafe impl Sync for Held {}
impl Held {
    /// Takes over the reference a constructor returned.
    fn new(o: Object) -> Option<Self> {
        (!o.is_null()).then_some(Self(o))
    }
    /// The same for constructors that return a "floating" reference.
    fn sink(o: Object) -> Option<Self> {
        // SAFETY: `o` is a GObject; sinking one that is not floating would add a reference, so check.
        unsafe {
            if !o.is_null() && glib::gobject_ffi::g_object_is_floating(o.cast()) != 0 {
                glib::gobject_ffi::g_object_ref_sink(o.cast());
            }
        }
        Self::new(o)
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: this is the reference we own.
        unsafe { glib::gobject_ffi::g_object_unref(self.0.cast()) }
    }
}

/// Runs a call that reports trouble through a `GError`.
fn checked(what: &str, call: impl FnOnce(GError) -> bool) -> Result<(), String> {
    let mut error = std::ptr::null_mut();
    if call(&mut error) {
        return Ok(());
    }
    if error.is_null() {
        return Err(what.into());
    }
    // SAFETY: a set error is ours to free, which `glib::Error` does.
    let e: glib::Error = unsafe { glib::translate::from_glib_full(error) };
    Err(format!("{what}: {e}"))
}

fn vk_error(what: &'static str) -> impl Fn(vk::Result) -> String {
    move |e| format!("{what}: {e}")
}

/// Everything that can be made once: the library, the Vulkan instance and its functions.
pub struct Vulkan {
    api: Api,
    raw: Held,
    entry: ash::Entry,
    instance: ash::Instance,
    context: gst::Context,
}

impl Vulkan {
    pub fn new() -> Result<Self, String> {
        let api = Api::load().ok_or("GStreamer's Vulkan library is missing or older than 1.24")?;
        if gst::ElementFactory::find("vulkanupload").is_none() {
            return Err("GStreamer's Vulkan plugin is missing, or there is no Vulkan driver".into());
        }
        // SAFETY: calls follow the library's documentation; `raw` keeps the instance alive for as long
        // as the function tables made from it.
        unsafe {
            let raw = Held::sink((api.gst_vulkan_instance_new)()).ok_or("no Vulkan instance")?;
            checked("Vulkan did not start", |e| (api.gst_vulkan_instance_fill_info)(raw.0, e) != 0)?;
            // GStreamer turns on X11 drawing when both are there, so ask for Wayland by name.
            for name in [c"VK_KHR_surface", c"VK_KHR_wayland_surface"] {
                if (api.gst_vulkan_instance_enable_extension)(raw.0, name.as_ptr()) == 0 {
                    return Err("the Vulkan driver cannot draw on Wayland".into());
                }
            }
            checked("Vulkan did not start", |e| (api.gst_vulkan_instance_open)(raw.0, e) != 0)?;
            let lib = open_library(c"libvulkan.so.1").ok_or("libvulkan is missing")?;
            let get = libc::dlsym(lib, c"vkGetInstanceProcAddr".as_ptr());
            if get.is_null() {
                return Err("libvulkan is not usable".into());
            }
            let entry = ash::Entry::from_static_fn(ash::StaticFn {
                get_instance_proc_addr: std::mem::transmute::<*mut c_void, vk::PFN_vkGetInstanceProcAddr>(get),
            });
            let instance = ash::Instance::load(entry.static_fn(), (*raw.0.cast::<RawInstance>()).instance);
            let context = gst::Context::new("gst.vulkan.instance", true);
            (api.gst_context_set_vulkan_instance)(context.to_glib_none().0, raw.0);
            Ok(Self { api, raw, entry, instance, context })
        }
    }
}

/// The graphics card, opened for one player, with what drawing needs from it.
///
/// Players do not share this. Cards have a single queue for decoding work, and only one thread at a
/// time may use a queue, but each of GStreamer's decoders guards it with a lock of its own. Two
/// decoders on one `VkDevice` therefore corrupt each other's work ("Xid 32" in NVIDIA's log).
pub struct Gpu {
    vulkan: Arc<Vulkan>,
    device: ash::Device,
    swapchains: ash::khr::swapchain::Device,
    surfaces: ash::khr::surface::Instance,
    physical: vk::PhysicalDevice,
    queue: Held,
    context: gst::Context,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    pass: vk::RenderPass,
    pipeline: vk::Pipeline,
    // Last: everything above belongs to it.
    raw: Held,
}

const FORMATS: [vk::Format; 2] = [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_UNORM];

// After a change in `shaders/`: glslc -O screen.frag -o screen.frag.spv (the same for screen.vert).

/// What the shader needs to know about a picture. Same layout as `Look` in `screen.frag`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    part: [f32; 4],
    red: [f32; 4],
    green: [f32; 4],
    blue: [f32; 4],
    whole: i32,
}

impl Look {
    fn bytes(&self) -> &[u8] {
        // SAFETY: plain numbers without padding.
        unsafe { std::slice::from_raw_parts((self as *const Self).cast(), size_of::<Self>()) }
    }
}

fn spirv(bytes: &[u8]) -> Vec<u32> {
    bytes.as_chunks().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

impl Gpu {
    pub fn open(vulkan: &Arc<Vulkan>) -> Result<Arc<Self>, String> {
        let api = &vulkan.api;
        // SAFETY: as in `Vulkan::new`. On an early return the driver frees what was made with the device.
        unsafe {
            let raw = Held::sink((api.gst_vulkan_device_new_with_index)(vulkan.raw.0, 0)).ok_or("no graphics card for Vulkan")?;
            (api.gst_vulkan_device_enable_extension)(raw.0, c"VK_KHR_swapchain".as_ptr());
            checked("the graphics card did not open", |e| (api.gst_vulkan_device_open)(raw.0, e) != 0)?;
            let queue = Held::sink((api.gst_vulkan_device_select_queue)(raw.0, vk::QueueFlags::GRAPHICS.as_raw())).ok_or("the graphics card cannot draw")?;
            let device = ash::Device::load(vulkan.instance.fp_v1_0(), (*raw.0.cast::<RawDevice>()).device);
            let physical = (api.gst_vulkan_device_get_physical_device)(raw.0);
            let context = gst::Context::new("gst.vulkan.device", true);
            (api.gst_context_set_vulkan_device)(context.to_glib_none().0, raw.0);

            let failed = vk_error("the graphics card could not be set up");
            let sampler = device
                .create_sampler(&vk::SamplerCreateInfo::default().mag_filter(vk::Filter::LINEAR).min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE).address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE), None)
                .map_err(&failed)?;
            let binding = |n| vk::DescriptorSetLayoutBinding::default().binding(n).descriptor_count(1)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).stage_flags(vk::ShaderStageFlags::FRAGMENT);
            let set_layout = device
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&[binding(0), binding(1)]), None)
                .map_err(&failed)?;
            let push = [vk::PushConstantRange::default().stage_flags(vk::ShaderStageFlags::FRAGMENT).size(size_of::<Look>() as u32)];
            let layout = device
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&[set_layout]).push_constant_ranges(&push), None)
                .map_err(&failed)?;
            let pass = render_pass(&device).map_err(&failed)?;
            let pipeline = draw_pipeline(&device, layout, pass).map_err(&failed)?;
            Ok(Arc::new(Self {
                swapchains: ash::khr::swapchain::Device::new(&vulkan.instance, &device),
                surfaces: ash::khr::surface::Instance::new(&vulkan.entry, &vulkan.instance),
                vulkan: Arc::clone(vulkan),
                device, physical, queue, context, sampler, set_layout, layout, pass, pipeline, raw,
            }))
        }
    }

    pub fn give_to(&self, pipeline: &gst::Pipeline) {
        use gst::prelude::ElementExt;
        pipeline.set_context(&self.vulkan.context);
    }

    /// Answers a neighbour element that asks which graphics card to use.
    pub fn answer(&self, query: &mut gst::QueryRef) -> bool {
        match query.view_mut() {
            gst::QueryViewMut::Context(q) if q.context_type() == "gst.vulkan.device" => q.set_context(&self.context),
            gst::QueryViewMut::Context(q) if q.context_type() == "gst.vulkan.instance" => q.set_context(&self.vulkan.context),
            _ => return false,
        }
        true
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: every canvas holds an `Arc` to this, so nothing uses these objects any more.
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_pipeline(self.pipeline, None);
            self.device.destroy_render_pass(self.pass, None);
            self.device.destroy_pipeline_layout(self.layout, None);
            self.device.destroy_descriptor_set_layout(self.set_layout, None);
            self.device.destroy_sampler(self.sampler, None);
        }
        let _ = &self.raw; // unreferenced after this, which closes the device
    }
}

unsafe fn render_pass(device: &ash::Device) -> Result<vk::RenderPass, vk::Result> {
    let attachments = [vk::AttachmentDescription::default()
        .format(FORMATS[0]).samples(vk::SampleCountFlags::TYPE_1)
        .load_op(vk::AttachmentLoadOp::DONT_CARE).store_op(vk::AttachmentStoreOp::STORE)
        .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE).stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
        .initial_layout(vk::ImageLayout::UNDEFINED).final_layout(vk::ImageLayout::PRESENT_SRC_KHR)];
    let colour = [vk::AttachmentReference { attachment: 0, layout: vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL }];
    let subpasses = [vk::SubpassDescription::default().pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS).color_attachments(&colour)];
    // SAFETY: the description is complete and refers to nothing that ends before the call.
    unsafe { device.create_render_pass(&vk::RenderPassCreateInfo::default().attachments(&attachments).subpasses(&subpasses), None) }
}

unsafe fn draw_pipeline(device: &ash::Device, layout: vk::PipelineLayout, pass: vk::RenderPass) -> Result<vk::Pipeline, vk::Result> {
    // SAFETY: the shaders are compiled from `shaders/` and match `layout` and `pass`.
    unsafe {
        let vert = device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&spirv(include_bytes!("shaders/screen.vert.spv"))), None)?;
        let frag = device.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&spirv(include_bytes!("shaders/screen.frag.spv"))), None)?;
        let stage = |stage, module| vk::PipelineShaderStageCreateInfo::default().stage(stage).module(module).name(c"main");
        let stages = [stage(vk::ShaderStageFlags::VERTEX, vert), stage(vk::ShaderStageFlags::FRAGMENT, frag)];
        let blend = [vk::PipelineColorBlendAttachmentState::default().color_write_mask(vk::ColorComponentFlags::RGBA)];
        let info = vk::GraphicsPipelineCreateInfo::default().stages(&stages).layout(layout).render_pass(pass);
        let vertex = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let view = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default().line_width(1.0);
        let samples = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let blending = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend);
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&[vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR]);
        let info = info.vertex_input_state(&vertex).input_assembly_state(&assembly).viewport_state(&view)
            .rasterization_state(&raster).multisample_state(&samples).color_blend_state(&blending).dynamic_state(&dynamic);
        let made = device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None);
        device.destroy_shader_module(vert, None);
        device.destroy_shader_module(frag, None);
        made.map(|p| p[0]).map_err(|(_, e)| e)
    }
}

/// Where to draw: a `wl_surface` and how many pixels its screen has.
#[derive(Clone, Copy)]
pub struct Place {
    pub surface: usize,
    pub pixels: (u32, u32),
}

/// One screen's chain of images to draw into.
struct Canvas {
    surface: vk::SurfaceKHR,
    pixels: (u32, u32),
    /// How large it is drawn, which depends on the video. The compositor enlarges the rest.
    size: (u32, u32),
    skip: bool,
    chain: vk::SwapchainKHR,
    views: Vec<vk::ImageView>,
    targets: Vec<vk::Framebuffer>,
}

/// Draws the pictures of one video on all its screens.
pub struct Painter {
    canvases: Vec<Canvas>,
    acquired: vk::Fence,
    descriptors: vk::DescriptorPool,
    set: vk::DescriptorSet,
    operation: Held,
    gpu: Arc<Gpu>,
}

// SAFETY: all Vulkan handles here are used by one thread at a time (`draw` takes `&mut self`).
unsafe impl Send for Painter {}

impl Painter {
    pub fn new(gpu: &Arc<Gpu>, wl_display: usize, places: &[Place]) -> Result<Self, String> {
        let failed = vk_error("the wallpaper surface could not be set up");
        let api = &gpu.vulkan.api;
        // SAFETY: `wl_display` and the surfaces are alive for as long as the painter, see `Live::stop`.
        unsafe {
            let mut pool = Object::default();
            checked("no command pool", |e| {
                pool = (api.gst_vulkan_queue_create_command_pool)(gpu.queue.0, e);
                !pool.is_null()
            })?;
            let pool = Held::sink(pool).ok_or("no command pool")?;
            let operation = Held::sink((api.gst_vulkan_operation_new)(pool.0)).ok_or("no Vulkan operation")?;
            if (api.gst_vulkan_operation_use_sync2)(operation.0) == 0 {
                return Err("the Vulkan driver is too old (no synchronization2)".into());
            }
            let sizes = [vk::DescriptorPoolSize { ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER, descriptor_count: 2 }];
            let descriptors = gpu.device.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(1).pool_sizes(&sizes), None).map_err(&failed)?;
            let mut painter = Self {
                canvases: Vec::new(), acquired: vk::Fence::null(), descriptors, set: vk::DescriptorSet::null(), operation, gpu: Arc::clone(gpu),
            };
            painter.acquired = gpu.device.create_fence(&vk::FenceCreateInfo::default(), None).map_err(&failed)?;
            painter.set = gpu.device
                .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(descriptors).set_layouts(&[gpu.set_layout]))
                .map_err(&failed)?[0];
            let wayland = ash::khr::wayland_surface::Instance::new(&gpu.vulkan.entry, &gpu.vulkan.instance);
            let family = (*gpu.queue.0.cast::<RawQueue>()).family;
            for place in places {
                let info = vk::WaylandSurfaceCreateInfoKHR::default().display(wl_display as *mut _).surface(place.surface as *mut _);
                let surface = wayland.create_wayland_surface(&info, None).map_err(&failed)?;
                painter.canvases.push(Canvas { surface, pixels: place.pixels, size: (0, 0), skip: false, chain: vk::SwapchainKHR::null(), views: Vec::new(), targets: Vec::new() });
                if !gpu.surfaces.get_physical_device_surface_support(gpu.physical, family, surface).map_err(&failed)? {
                    return Err("this graphics card cannot show pictures on this screen".into());
                }
            }
            Ok(painter)
        }
    }

    /// Which screens, in the order they were given, need no new pictures for now.
    pub fn skip(&mut self, which: &[bool]) {
        self.canvases.iter_mut().zip(which).for_each(|(c, skip)| c.skip = *skip);
    }

    /// (Re)creates the images of one canvas.
    unsafe fn prepare(gpu: &Gpu, canvas: &mut Canvas) -> Result<(), vk::Result> {
        // SAFETY: the caller made sure no drawing is going on.
        unsafe {
            let caps = gpu.surfaces.get_physical_device_surface_capabilities(gpu.physical, canvas.surface)?;
            let formats = gpu.surfaces.get_physical_device_surface_formats(gpu.physical, canvas.surface)?;
            if !formats.iter().any(|f| f.format == FORMATS[0]) {
                return Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED);
            }
            let modes = gpu.surfaces.get_physical_device_surface_present_modes(gpu.physical, canvas.surface)?;
            // "Mailbox" never waits for the compositor, which stops answering for hidden surfaces.
            let mode = if modes.contains(&vk::PresentModeKHR::MAILBOX) { vk::PresentModeKHR::MAILBOX } else { vk::PresentModeKHR::FIFO };
            let most = if caps.max_image_count == 0 { u32::MAX } else { caps.max_image_count };
            let alpha = if caps.supported_composite_alpha.contains(vk::CompositeAlphaFlagsKHR::OPAQUE) { vk::CompositeAlphaFlagsKHR::OPAQUE } else { vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED };
            let extent = vk::Extent2D { width: canvas.size.0, height: canvas.size.1 };
            let old = canvas.chain;
            let info = vk::SwapchainCreateInfoKHR::default()
                .surface(canvas.surface).min_image_count(caps.min_image_count.max(3).min(most)).image_format(FORMATS[0])
                .image_color_space(vk::ColorSpaceKHR::SRGB_NONLINEAR).image_extent(extent).image_array_layers(1)
                .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT).pre_transform(caps.current_transform)
                .composite_alpha(alpha).present_mode(mode).clipped(true).old_swapchain(old);
            let chain = gpu.swapchains.create_swapchain(&info, None)?;
            canvas.clear(gpu);
            canvas.chain = chain;
            for image in gpu.swapchains.get_swapchain_images(chain)? {
                let view = gpu.device.create_image_view(&view_of(image, FORMATS[0], vk::ImageAspectFlags::COLOR), None)?;
                canvas.views.push(view);
                let info = vk::FramebufferCreateInfo::default().render_pass(gpu.pass).attachments(std::slice::from_ref(&view)).width(extent.width).height(extent.height).layers(1);
                canvas.targets.push(gpu.device.create_framebuffer(&info, None)?);
            }
            Ok(())
        }
    }

    /// The next image to draw into, or `None` when the compositor has none to give right now.
    unsafe fn acquire(gpu: &Gpu, canvas: &mut Canvas, fence: vk::Fence) -> Result<Option<u32>, vk::Result> {
        // SAFETY: `fence` is unsignalled and unused at this point.
        unsafe {
            for _ in 0..2 {
                if canvas.chain == vk::SwapchainKHR::null() {
                    Self::prepare(gpu, canvas)?;
                }
                match gpu.swapchains.acquire_next_image(canvas.chain, 100_000_000, vk::Semaphore::null(), fence) {
                    Ok((i, _)) => {
                        gpu.device.wait_for_fences(&[fence], true, u64::MAX)?;
                        gpu.device.reset_fences(&[fence])?;
                        return Ok(Some(i));
                    }
                    Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => return Ok(None),
                    Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Self::prepare(gpu, canvas)?,
                    Err(e) => return Err(e),
                }
            }
            Ok(None)
        }
    }

    /// Shows one decoded picture on every screen, and returns once the graphics card is done with it.
    /// `false` when no screen could take it right now.
    pub fn draw(&mut self, buffer: &gst::BufferRef, video: &gst_video::VideoInfo) -> Result<bool, String> {
        let failed = vk_error("drawing failed");
        let gpu = Arc::clone(&self.gpu);
        let api = &gpu.vulkan.api;
        // SAFETY: the picture stays alive during the call, and the wait at the end means that nothing
        // made here is still in use when it is destroyed.
        unsafe {
            let planes = planes(api, buffer, video)?;
            let mut images = Vec::with_capacity(self.canvases.len());
            for (n, canvas) in self.canvases.iter_mut().enumerate().filter(|(_, c)| !c.skip) {
                let size = drawn_size((video.width(), video.height()), canvas.pixels);
                if canvas.size != size {
                    canvas.size = size;
                    canvas.clear(&gpu); // every earlier picture was waited for
                }
                if let Some(i) = Self::acquire(&gpu, canvas, self.acquired).map_err(&failed)? {
                    images.push((n, i));
                }
            }
            if images.is_empty() {
                return Ok(false);
            }
            let mut views = Vec::with_capacity(2);
            for (image, format, aspect) in &planes.views {
                match gpu.device.create_image_view(&view_of(*image, *format, *aspect), None) {
                    Ok(v) => views.push(v),
                    Err(e) => {
                        views.iter().for_each(|v| gpu.device.destroy_image_view(*v, None));
                        return Err(failed(e));
                    }
                }
            }
            let result = self.record(&gpu, buffer, video, &planes, &views, &images);
            if result.is_err() {
                (api.gst_vulkan_operation_reset)(self.operation.0);
            }
            (api.gst_vulkan_operation_wait)(self.operation.0);
            views.iter().for_each(|v| gpu.device.destroy_image_view(*v, None));
            result?;
            let queue = (*gpu.queue.0.cast::<RawQueue>()).queue;
            for (n, i) in images {
                let canvas = &mut self.canvases[n];
                (api.gst_vulkan_queue_submit_lock)(gpu.queue.0);
                let shown = gpu.swapchains.queue_present(queue, &vk::PresentInfoKHR::default().swapchains(&[canvas.chain]).image_indices(&[i]));
                (api.gst_vulkan_queue_submit_unlock)(gpu.queue.0);
                match shown {
                    Ok(_) => {}
                    Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => Self::prepare(&gpu, canvas).map_err(&failed)?,
                    Err(e) => return Err(failed(e)),
                }
            }
            Ok(true)
        }
    }

    unsafe fn record(&self, gpu: &Gpu, buffer: &gst::BufferRef, video: &gst_video::VideoInfo, planes: &Planes, views: &[vk::ImageView], images: &[(usize, u32)]) -> Result<(), String> {
        let api = &gpu.vulkan.api;
        let op = self.operation.0;
        let frame = buffer.as_ptr() as *mut gst::ffi::GstBuffer;
        const ALL: u64 = vk::PipelineStageFlags2::ALL_COMMANDS.as_raw();
        // SAFETY: called by `draw` only, with everything alive until the graphics card is done.
        unsafe {
            checked("no command buffer", |e| (api.gst_vulkan_operation_begin)(op, e) != 0)?;
            let cmd = (*(*op.cast::<RawOperation>()).cmd_buf).cmd;
            // Wait for the decoder, then make the picture readable for the shader. GStreamer keeps
            // track of the state, so the decoder can still use the picture as a reference.
            if (api.gst_vulkan_operation_add_dependency_frame)(op, frame, ALL, ALL) == 0
                || (api.gst_vulkan_operation_add_frame_barrier)(op, frame, ALL, vk::PipelineStageFlags2::FRAGMENT_SHADER.as_raw(),
                    vk::AccessFlags2::SHADER_READ.as_raw(), vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL, std::ptr::null_mut()) == 0
            {
                return Err("the picture cannot be waited for".into());
            }
            let barriers = (api.gst_vulkan_operation_retrieve_image_barriers)(op);
            if !barriers.is_null() {
                let info = vk::DependencyInfo {
                    image_memory_barrier_count: (*barriers).len,
                    p_image_memory_barriers: (*barriers).data.cast(),
                    ..Default::default()
                };
                (api.gst_vulkan_operation_pipeline_barrier2)(op, &info);
                glib::ffi::g_array_unref(barriers);
            }
            let info = |view: vk::ImageView| [vk::DescriptorImageInfo { sampler: gpu.sampler, image_view: view, image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL }];
            let (first, second) = (info(views[0]), info(*views.last().unwrap_or(&views[0])));
            let write = |n, info| vk::WriteDescriptorSet::default().dst_set(self.set).dst_binding(n).descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER).image_info(info);
            gpu.device.update_descriptor_sets(&[write(0, &first), write(1, &second)], &[]);
            for (n, i) in images {
                let canvas = &self.canvases[*n];
                let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: canvas.size.0, height: canvas.size.1 } };
                let look = look(video, planes.stored, canvas.size);
                gpu.device.cmd_begin_render_pass(cmd, &vk::RenderPassBeginInfo::default().render_pass(gpu.pass).framebuffer(canvas.targets[*i as usize]).render_area(area), vk::SubpassContents::INLINE);
                gpu.device.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, gpu.pipeline);
                gpu.device.cmd_bind_descriptor_sets(cmd, vk::PipelineBindPoint::GRAPHICS, gpu.layout, 0, &[self.set], &[]);
                gpu.device.cmd_push_constants(cmd, gpu.layout, vk::ShaderStageFlags::FRAGMENT, 0, look.bytes());
                gpu.device.cmd_set_viewport(cmd, 0, &[vk::Viewport { x: 0.0, y: 0.0, width: canvas.size.0 as f32, height: canvas.size.1 as f32, min_depth: 0.0, max_depth: 1.0 }]);
                gpu.device.cmd_set_scissor(cmd, 0, &[area]);
                gpu.device.cmd_draw(cmd, 3, 1, 0, 0);
                gpu.device.cmd_end_render_pass(cmd);
            }
            checked("the graphics card refused the picture", |e| (api.gst_vulkan_operation_end)(op, e) != 0)
        }
    }
}

impl Canvas {
    unsafe fn clear(&mut self, gpu: &Gpu) {
        // SAFETY: the caller made sure these are no longer in use.
        unsafe {
            self.targets.drain(..).for_each(|t| gpu.device.destroy_framebuffer(t, None));
            self.views.drain(..).for_each(|v| gpu.device.destroy_image_view(v, None));
            gpu.swapchains.destroy_swapchain(self.chain, None);
        }
        self.chain = vk::SwapchainKHR::null();
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        // SAFETY: nothing is drawing any more; waiting covers what is still being shown.
        unsafe {
            (self.gpu.vulkan.api.gst_vulkan_operation_wait)(self.operation.0);
            (self.gpu.vulkan.api.gst_vulkan_queue_submit_lock)(self.gpu.queue.0);
            let _ = self.gpu.device.queue_wait_idle((*self.gpu.queue.0.cast::<RawQueue>()).queue);
            (self.gpu.vulkan.api.gst_vulkan_queue_submit_unlock)(self.gpu.queue.0);
            for mut c in self.canvases.drain(..) {
                c.clear(&self.gpu);
                self.gpu.surfaces.destroy_surface(c.surface, None);
            }
            self.gpu.device.destroy_fence(self.acquired, None);
            self.gpu.device.destroy_descriptor_pool(self.descriptors, None);
        }
    }
}

fn view_of(image: vk::Image, format: vk::Format, aspect: vk::ImageAspectFlags) -> vk::ImageViewCreateInfo<'static> {
    let range = vk::ImageSubresourceRange { aspect_mask: aspect, base_mip_level: 0, level_count: 1, base_array_layer: 0, layer_count: 1 };
    vk::ImageViewCreateInfo::default().image(image).view_type(vk::ImageViewType::TYPE_2D).format(format).subresource_range(range)
}

/// The images that make up one picture.
struct Planes {
    views: Vec<(vk::Image, vk::Format, vk::ImageAspectFlags)>,
    /// Size of the stored picture, which decoders round up to whole blocks.
    stored: (u32, u32),
}

fn planes(api: &Api, buffer: &gst::BufferRef, video: &gst_video::VideoInfo) -> Result<Planes, String> {
    use vk::{Format, ImageAspectFlags as Aspect};
    let mut images = Vec::new();
    for m in buffer.iter_memories().take(2) {
        let m = m.as_ptr() as *mut gst::ffi::GstMemory;
        // SAFETY: checked to be the type whose layout `RawImageMemory` describes.
        unsafe {
            if (api.gst_is_vulkan_image_memory)(m) == 0 {
                return Err("the picture is not on the graphics card".into());
            }
            let m = m.cast::<RawImageMemory>();
            images.push(((*m).image, (*m).create_info.format, (*m).create_info.extent));
        }
    }
    let Some((first, format, extent)) = images.first().copied() else { return Err("an empty picture".into()) };
    let views = match (video.format(), images.get(1)) {
        (gst_video::VideoFormat::Nv12, None) => vec![(first, Format::R8_UNORM, Aspect::PLANE_0), (first, Format::R8G8_UNORM, Aspect::PLANE_1)],
        // Ten bits, stored in the upper part of sixteen.
        (gst_video::VideoFormat::P01010le, None) => vec![(first, Format::R16_UNORM, Aspect::PLANE_0), (first, Format::R16G16_UNORM, Aspect::PLANE_1)],
        (gst_video::VideoFormat::Nv12, Some((second, second_format, _))) => vec![(first, format, Aspect::COLOR), (*second, *second_format, Aspect::COLOR)],
        (gst_video::VideoFormat::Rgba | gst_video::VideoFormat::Bgra, None) => vec![(first, format, Aspect::COLOR)],
        (other, _) => return Err(format!("pictures in {other} are not supported")),
    };
    Ok(Planes { views, stored: (extent.width, extent.height) })
}

/// How to turn Y, Cb and Cr into red, green and blue: one row for each, applied to (Y, Cb, Cr, 1).
fn matrix(kr: f32, kb: f32, full_range: bool) -> [[f32; 4]; 3] {
    let kg = 1.0 - kr - kb;
    let (y, c, black) = if full_range { (1.0, 1.0, 0.0) } else { (255.0 / 219.0, 255.0 / 224.0, 16.0 / 255.0) };
    let middle = 128.0 / 255.0;
    let row = |cb: f32, cr: f32| [y, cb * c, cr * c, -black * y - (cb + cr) * c * middle];
    [
        row(0.0, 2.0 * (1.0 - kr)),
        row(-2.0 * (1.0 - kb) * kb / kg, -2.0 * (1.0 - kr) * kr / kg),
        row(2.0 * (1.0 - kb), 0.0),
    ]
}

fn look(video: &gst_video::VideoInfo, stored: (u32, u32), canvas: (u32, u32)) -> Look {
    use gst_video::{VideoColorMatrix as M, VideoColorRange};
    let colours = video.colorimetry();
    let (kr, kb) = match colours.matrix() {
        M::Bt601 | M::Fcc | M::Smpte240m => (0.299, 0.114),
        M::Bt2020 => (0.2627, 0.0593),
        M::Bt709 => (0.2126, 0.0722),
        // Videos that do not say: small ones follow the old television standard.
        _ if video.height() < 720 => (0.299, 0.114),
        _ => (0.2126, 0.0722),
    };
    let [red, green, blue] = matrix(kr, kb, colours.range() == VideoColorRange::Range0_255);
    let whole = video.is_rgb() as i32;
    Look { part: part((video.width(), video.height()), stored, canvas), red, green, blue, whole }
}

/// The middle part of a video with the shape of the canvas, as fractions of the stored picture.
fn part(video: (u32, u32), stored: (u32, u32), canvas: (u32, u32)) -> [f32; 4] {
    let f = |v: u32| v.max(1) as f32;
    let (vw, vh) = (f(video.0), f(video.1));
    let aspect = f(canvas.0) / f(canvas.1);
    let (w, h) = (vw.min(vh * aspect), vh.min(vw / aspect));
    let (sw, sh) = (f(stored.0), f(stored.1));
    [(vw - w) / 2.0 / sw, (vh - h) / 2.0 / sh, w / sw, h / sh]
}

/// How many pixels to draw for a `video` that fills a screen of `pixels`: never more than the video
/// has, because the compositor enlarges for free.
fn drawn_size(video: (u32, u32), pixels: (u32, u32)) -> (u32, u32) {
    let ratio = |v: u32, p: u32| v.max(1) as f64 / p.max(1) as f64;
    // The video covers the screen, so the side that needs the least enlarging decides.
    let scale = ratio(video.0, pixels.0).min(ratio(video.1, pixels.1)).min(1.0);
    let size = |p: u32| ((p as f64 * scale).round() as u32).max(1);
    (size(pixels.0), size(pixels.1))
}

/// The Vulkan decoder for a compressed stream, and the parser that feeds it, if there is one.
pub fn decoder_for(caps: &gst::StructureRef) -> Option<(&'static str, &'static str)> {
    let pair = match caps.name().as_str() {
        "video/x-h264" => ("h264parse", "vulkanh264dec"),
        "video/x-h265" => ("h265parse", "vulkanh265dec"),
        "video/x-av1" => ("av1parse", "vulkanav1dec"),
        "video/x-vp9" => ("vp9parse", "vulkanvp9dec"),
        _ => return None,
    };
    (gst::ElementFactory::find(pair.0).is_some() && gst::ElementFactory::find(pair.1).is_some()).then_some(pair)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(m: [[f32; 4]; 3], ycc: [f32; 3]) -> [i32; 3] {
        m.map(|r| ((r[0] * ycc[0] / 255.0 + r[1] * ycc[1] / 255.0 + r[2] * ycc[2] / 255.0 + r[3]) * 255.0).round() as i32)
    }

    #[test]
    fn colours_come_out_right() {
        let hd = matrix(0.2126, 0.0722, false);
        assert_eq!(rgb(hd, [16.0, 128.0, 128.0]), [0, 0, 0]);
        assert_eq!(rgb(hd, [235.0, 128.0, 128.0]), [255, 255, 255]);
        let red = rgb(hd, [63.0, 102.0, 240.0]);
        assert!(red[0] >= 253 && red[1].abs() <= 2 && red[2].abs() <= 2, "{red:?}");
        assert_eq!(rgb(matrix(0.299, 0.114, true), [255.0, 128.0, 128.0]), [255, 255, 255]);
    }

    #[test]
    fn a_video_of_another_shape_is_cut_in_the_middle() {
        assert_eq!(part((3840, 2160), (3840, 2160), (2560, 1440)), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(part((1000, 1000), (1000, 1000), (2000, 1000)), [0.0, 0.25, 1.0, 0.5]);
        // Decoders store 1080 lines as 1088: the extra ones must not show.
        assert_eq!(part((1920, 1080), (1920, 1088), (1920, 1080)), [0.0, 0.0, 1.0, 1080.0 / 1088.0]);
    }

    #[test]
    fn small_videos_are_drawn_small() {
        assert_eq!(drawn_size((3840, 2160), (2560, 1440)), (2560, 1440));
        assert_eq!(drawn_size((960, 540), (3840, 2160)), (960, 540));
        assert_eq!(drawn_size((1000, 1000), (2000, 1000)), (1000, 500));
        assert_eq!(drawn_size((0, 0), (0, 0)), (1, 1));
    }
}
