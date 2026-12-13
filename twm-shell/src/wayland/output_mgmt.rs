//! Single-display `wlr-output-management-unstable-v1` (`zwlr_output_manager_v1`) support.

use super::WaylandState;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
};
use wayland_protocols_wlr::output_management::v1::server::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

pub struct OutputManagerState;

impl OutputManagerState {
    pub fn register_global(dh: &DisplayHandle) {
        dh.create_global::<WaylandState, ZwlrOutputManagerV1, ()>(4, ());
    }
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for WaylandState {
    fn bind(
        state: &mut Self,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        let mut head_init = None;
        if let Some(client) = manager.client() {
            if let Ok(head) = client.create_resource::<ZwlrOutputHeadV1, (), WaylandState>(
                &state.display_handle,
                manager.version(),
                (),
            ) {
                manager.head(&head);
                head.name(state.output.name());
                head.description("twm primary display".to_string());
                head.enabled(1);
                let loc = state.output.current_location();
                head.position(loc.x, loc.y);
                let scale = state.output.current_scale().fractional_scale();
                head.scale(scale);
                if let Some(cur_mode) = state.output.current_mode() {
                    if let Ok(mode) = client.create_resource::<ZwlrOutputModeV1, (), WaylandState>(
                        &state.display_handle,
                        manager.version(),
                        (),
                    ) {
                        head.mode(&mode);
                        mode.size(cur_mode.size.w, cur_mode.size.h);
                        mode.refresh(cur_mode.refresh);
                        mode.preferred();
                        head.current_mode(&mode);
                    }
                }
                head_init = Some(head);
            }
        }
        let _ = head_init;
        manager.done(1);
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for WaylandState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial: _ } => {
                data_init.init(id, ());
            }
            zwlr_output_manager_v1::Request::Stop => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputHeadV1, ()> for WaylandState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputHeadV1,
        _request: zwlr_output_head_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputModeV1, ()> for WaylandState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputModeV1,
        _request: zwlr_output_mode_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for WaylandState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        resource: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_configuration_v1::Request::EnableHead { id, head: _ } => {
                data_init.init(id, ());
            }
            zwlr_output_configuration_v1::Request::DisableHead { .. } => {}
            zwlr_output_configuration_v1::Request::Apply => {
                resource.succeeded();
            }
            zwlr_output_configuration_v1::Request::Test => {
                resource.succeeded();
            }
            zwlr_output_configuration_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for WaylandState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputConfigurationHeadV1,
        _request: zwlr_output_configuration_head_v1::Request,
        _data: &(),
        _dhandle: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}
