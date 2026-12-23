use std::sync::Arc;

use concord_common::sync::lock;
use concord_tun::SelfExclusion;

use crate::engine::Engine;
use crate::tun::KeepOffDevice;

pub(super) fn for_engine(engine: &Engine) -> Option<Arc<dyn SelfExclusion>> {
    let auto_detect = !engine.is_android()
        && lock(&engine.tun_config)
            .as_ref()
            .is_some_and(|desired| desired.config.auto_detect_interface);
    auto_detect.then(|| {
        Arc::new(KeepOffDevice {
            platform: engine.shared.platform.clone(),
            sockets: engine.shared.sockets.clone(),
            tunnel: engine.shared.tunnel.clone(),
            auto_detect: true,
        }) as Arc<dyn SelfExclusion>
    })
}
