use std::{
    env, fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use tracing::info;

use crate::{
    error::AppError,
    shortcut::{ShortcutPresetLibrary, ShortcutProfile},
};

const CONFIG_VERSION: u32 = 14;
pub const MAX_LATEST_CONTACT_MOVE_TOLERANCE_MS: u32 = 100;
const APP_DIR: &str = "AirSlatePcServer";
const CONFIG_FILE: &str = "config.toml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct UsbInterface {
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
}

impl UsbInterface {
    pub const fn new(class: u8, subclass: u8, protocol: u8) -> Self {
        Self {
            class,
            subclass,
            protocol,
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(Self::default());
        }

        let parts = value.split('/').collect::<Vec<_>>();
        let [class, subclass, protocol] = parts.as_slice() else {
            return Err("格式必须为 XX/XX/XX，每段是两位十六进制数".to_owned());
        };
        if class.len() != 2 || subclass.len() != 2 || protocol.len() != 2 {
            return Err("格式必须为 XX/XX/XX，每段是两位十六进制数".to_owned());
        }

        let class = parse_hex_byte(class)?;
        let subclass = parse_hex_byte(subclass)?;
        let protocol = parse_hex_byte(protocol)?;
        Ok(Self::new(class, subclass, protocol))
    }

    pub const fn matches(self, class: u8, subclass: u8, protocol: u8) -> bool {
        self.class == class && self.subclass == subclass && self.protocol == protocol
    }
}

impl Default for UsbInterface {
    fn default() -> Self {
        Self::new(0xFF, 0x50, 0x01)
    }
}

impl std::fmt::Display for UsbInterface {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{:02X}/{:02X}/{:02X}",
            self.class, self.subclass, self.protocol
        )
    }
}

impl TryFrom<String> for UsbInterface {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<UsbInterface> for String {
    fn from(value: UsbInterface) -> Self {
        value.to_string()
    }
}

fn parse_hex_byte(value: &str) -> Result<u8, String> {
    u8::from_str_radix(value, 16).map_err(|_| format!("{value} 不是有效的两位十六进制数"))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PressureCurveControlPoint {
    pub x: f32,
    pub y: f32,
}

impl Default for PressureCurveControlPoint {
    fn default() -> Self {
        Self { x: 0.33, y: 0.33 }
    }
}

impl PressureCurveControlPoint {
    pub fn normalize(&mut self) {
        self.x = self.x.clamp(0.0, 1.0);
        self.y = self.y.clamp(0.0, 1.0);
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PressureCurve {
    pub control_point1: PressureCurveControlPoint,
    pub control_point2: PressureCurveControlPoint,
}

impl Default for PressureCurve {
    fn default() -> Self {
        Self {
            control_point1: PressureCurveControlPoint { x: 0.33, y: 0.33 },
            control_point2: PressureCurveControlPoint { x: 0.66, y: 0.66 },
        }
    }
}

impl PressureCurve {
    pub fn normalize(&mut self) {
        self.control_point1.normalize();
        self.control_point2.normalize();
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PointerOutput {
    #[default]
    Pen,
    Mouse,
}

impl PointerOutput {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Pen => 0,
            Self::Mouse => 1,
        }
    }
}

impl TryFrom<u8> for PointerOutput {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Pen),
            1 => Ok(Self::Mouse),
            _ => Err(format!("笔输入输出模式编码无效：{value}")),
        }
    }
}

/// Which published releases the in-app updater offers.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    /// Only stable releases.
    #[default]
    Stable,
    /// The newest release, stable or prerelease.
    Prerelease,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HoverMovePolicy {
    #[default]
    PreserveAll,
    LightReduction,
    BalancedReduction,
    Latest,
}

impl HoverMovePolicy {
    pub const fn level(self) -> u8 {
        match self {
            Self::PreserveAll => 0,
            Self::LightReduction => 1,
            Self::BalancedReduction => 2,
            Self::Latest => 3,
        }
    }

    pub const fn interval_ms(self) -> Option<u64> {
        match self {
            Self::PreserveAll | Self::Latest => None,
            Self::LightReduction => Some(4),
            Self::BalancedReduction => Some(8),
        }
    }
}

impl TryFrom<u8> for HoverMovePolicy {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::PreserveAll),
            1 => Ok(Self::LightReduction),
            2 => Ok(Self::BalancedReduction),
            3 => Ok(Self::Latest),
            _ => Err(format!("hover 轨迹保留策略必须是 0–3，收到 {value}")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub config_version: u32,
    pub app_name: String,
    pub launch_at_startup: bool,
    pub latest_contact_move_only: bool,
    pub latest_contact_move_tolerance_ms: u32,
    pub hover_move_policy: HoverMovePolicy,
    pub preempt_previous_stroke: bool,
    pub precise_anchor_correction_enabled: bool,
    pub stroke_smoothing_enabled: bool,
    pub pointer_output: PointerOutput,
    pub update_channel: UpdateChannel,
    pub wired_connection_enabled: bool,
    pub usb_interface: UsbInterface,
    pub selected_monitor_id: Option<String>,
    pub pressure_curve: PressureCurve,
    pub shortcut_profile: ShortcutProfile,
    pub shortcut_presets: ShortcutPresetLibrary,
}

impl Default for Config {
    fn default() -> Self {
        let default_profile = ShortcutProfile::default();
        let mut shortcut_presets = ShortcutPresetLibrary::default();
        shortcut_presets.normalize_with_legacy(&default_profile);

        Self {
            config_version: CONFIG_VERSION,
            app_name: "airslate_pc_server".to_string(),
            launch_at_startup: false,
            latest_contact_move_only: false,
            latest_contact_move_tolerance_ms: 0,
            hover_move_policy: HoverMovePolicy::default(),
            preempt_previous_stroke: false,
            precise_anchor_correction_enabled: false,
            stroke_smoothing_enabled: false,
            pointer_output: PointerOutput::default(),
            update_channel: UpdateChannel::default(),
            wired_connection_enabled: true,
            usb_interface: UsbInterface::default(),
            selected_monitor_id: None,
            pressure_curve: PressureCurve::default(),
            shortcut_profile: default_profile,
            shortcut_presets,
        }
    }
}

impl Config {
    pub fn load_or_create(path: &Path) -> Result<Self, AppError> {
        if path.exists() {
            return Self::load(path);
        }

        let config = Self::default();
        config.save(path)?;
        info!(path = %path.display(), "created default config");
        Ok(config)
    }

    pub fn load(path: &Path) -> Result<Self, AppError> {
        let raw = fs::read_to_string(path)?;
        let mut config = toml::from_str::<Self>(&raw).map_err(|source| AppError::ConfigParse {
            path: path.to_path_buf(),
            source,
        })?;
        config.normalize();
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<(), AppError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let raw = toml::to_string_pretty(self)?;
        fs::write(path, raw)?;
        Ok(())
    }

    pub fn normalize(&mut self) {
        self.config_version = CONFIG_VERSION;
        self.pressure_curve.normalize();
        self.latest_contact_move_tolerance_ms = self
            .latest_contact_move_tolerance_ms
            .min(MAX_LATEST_CONTACT_MOVE_TOLERANCE_MS);
        self.shortcut_profile.remove_disabled_overrides();
        self.shortcut_profile.remove_fixed_binding_overrides();
        self.shortcut_presets
            .normalize_with_legacy(&self.shortcut_profile);
        for preset in &mut self.shortcut_presets.presets {
            preset.profile.remove_disabled_overrides();
            preset.profile.remove_fixed_binding_overrides();
        }
        if let Some(active) = self.shortcut_presets.active() {
            self.shortcut_profile = active.profile.clone();
        }
    }
}

pub fn config_path() -> Result<PathBuf, AppError> {
    Ok(config_base_dir()?.join(APP_DIR).join(CONFIG_FILE))
}

#[cfg(windows)]
fn config_base_dir() -> Result<PathBuf, AppError> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or(AppError::MissingConfigBase("LOCALAPPDATA"))
}

#[cfg(target_os = "macos")]
fn config_base_dir() -> Result<PathBuf, AppError> {
    let home = env::var_os("HOME").ok_or(AppError::MissingConfigBase("HOME"))?;
    Ok(PathBuf::from(home)
        .join("Library")
        .join("Application Support"))
}

#[cfg(target_os = "linux")]
fn config_base_dir() -> Result<PathBuf, AppError> {
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME")
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
    }

    let home = env::var_os("HOME").ok_or(AppError::MissingConfigBase("HOME"))?;
    Ok(PathBuf::from(home).join(".config"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcut::{BindingId, GestureBinding, KeyCode, ShortcutAction, StylusTrigger};

    #[test]
    fn config_serializes_custom_bindings_with_string_keys() {
        let mut config = Config::default();
        config.shortcut_profile.set_custom_binding(
            BindingId::StylusTrigger(StylusTrigger::TwoTap),
            ShortcutAction::TriggerChord(vec![KeyCode::Control, KeyCode::Y]),
        );
        config
            .shortcut_presets
            .active_mut()
            .expect("active preset")
            .profile = config.shortcut_profile.clone();

        let raw = toml::to_string_pretty(&config).expect("config should serialize");

        assert!(raw.contains("stylus:two_tap"));
        assert!(raw.contains("TriggerChord"));
    }

    #[test]
    fn config_round_trips_custom_bindings() {
        let mut config = Config::default();
        config.shortcut_profile.set_custom_binding(
            BindingId::Gesture(GestureBinding::LongPress { fingers: 1 }),
            ShortcutAction::HoldKeys(vec![KeyCode::Z]),
        );
        config
            .shortcut_presets
            .active_mut()
            .expect("active preset")
            .profile = config.shortcut_profile.clone();

        let raw = toml::to_string_pretty(&config).expect("config should serialize");
        let restored = toml::from_str::<Config>(&raw).expect("config should deserialize");

        assert_eq!(
            restored
                .shortcut_profile
                .custom_bindings
                .get(&BindingId::Gesture(GestureBinding::LongPress {
                    fingers: 1
                })),
            Some(&ShortcutAction::HoldKeys(vec![KeyCode::Z]))
        );
    }

    #[test]
    fn usb_interface_defaults_to_the_current_harmony_signature() {
        let config = Config::default();

        assert_eq!(config.usb_interface, UsbInterface::new(0xFF, 0x50, 0x01));
        assert_eq!(config.usb_interface.to_string(), "FF/50/01");
    }

    #[test]
    fn usb_interface_round_trips_as_a_canonical_hex_string() {
        let configured = UsbInterface::parse("aa/bb/0c").expect("USB interface should parse");
        let config = Config {
            usb_interface: configured,
            ..Config::default()
        };
        let raw = toml::to_string(&config).expect("config should serialize");
        let restored = toml::from_str::<Config>(&raw).expect("config should load");

        assert_eq!(configured, UsbInterface::new(0xAA, 0xBB, 0x0C));
        assert_eq!(restored.usb_interface, configured);
        assert!(raw.contains("usb_interface = \"AA/BB/0C\""));
    }

    #[test]
    fn usb_interface_rejects_non_hex_or_non_canonical_shapes() {
        assert_eq!(UsbInterface::parse(""), Ok(UsbInterface::default()));
        assert!(UsbInterface::parse("FF-50-01").is_err());
        assert!(UsbInterface::parse("FFF/50/01").is_err());
        assert!(UsbInterface::parse("FF/5G/01").is_err());
    }

    #[test]
    fn old_config_defaults_to_the_current_usb_interface() {
        let config = Config::default();
        let raw = toml::to_string_pretty(&config).expect("config should serialize");
        let mut table = toml::from_str::<toml::Table>(&raw).expect("config should be a table");
        table.remove("usb_interface");
        let old_raw = toml::to_string(&table).expect("old config should serialize");
        let restored = toml::from_str::<Config>(&old_raw).expect("old config should deserialize");

        assert_eq!(restored.usb_interface, UsbInterface::default());
    }

    #[test]
    fn wired_connection_defaults_on_and_round_trips() {
        let defaults = Config::default();
        assert!(defaults.wired_connection_enabled);

        let mut configured = defaults;
        configured.wired_connection_enabled = false;
        let raw = toml::to_string(&configured).expect("config should serialize");
        let restored = toml::from_str::<Config>(&raw).expect("config should deserialize");

        assert!(!restored.wired_connection_enabled);
    }

    #[test]
    fn old_config_enables_wired_connection() {
        let config = Config::default();
        let raw = toml::to_string_pretty(&config).expect("config should serialize");
        let mut table = toml::from_str::<toml::Table>(&raw).expect("config should be a table");
        table.remove("wired_connection_enabled");
        let old_raw = toml::to_string(&table).expect("old config should serialize");
        let restored = toml::from_str::<Config>(&old_raw).expect("old config should deserialize");

        assert!(restored.wired_connection_enabled);
    }

    #[test]
    fn lossy_input_policies_default_off_and_round_trip() {
        let defaults = Config::default();
        assert!(!defaults.latest_contact_move_only);
        assert!(!defaults.preempt_previous_stroke);
        assert_eq!(defaults.hover_move_policy, HoverMovePolicy::PreserveAll);

        let mut configured = defaults;
        configured.latest_contact_move_only = true;
        configured.latest_contact_move_tolerance_ms = 24;
        configured.hover_move_policy = HoverMovePolicy::Latest;
        configured.preempt_previous_stroke = true;
        let raw = toml::to_string(&configured).expect("config should serialize");
        let restored = toml::from_str::<Config>(&raw).expect("config should deserialize");
        assert!(restored.latest_contact_move_only);
        assert_eq!(restored.latest_contact_move_tolerance_ms, 24);
        assert_eq!(restored.hover_move_policy, HoverMovePolicy::Latest);
        assert!(restored.preempt_previous_stroke);
    }

    #[test]
    fn old_config_defaults_to_lossless_hover_moves() {
        let config = Config::default();
        let raw = toml::to_string_pretty(&config).expect("config should serialize");
        let mut table = toml::from_str::<toml::Table>(&raw).expect("config should be a table");
        table.remove("hover_move_policy");
        let old_raw = toml::to_string(&table).expect("old config should serialize");
        let restored = toml::from_str::<Config>(&old_raw).expect("old config should deserialize");

        assert_eq!(restored.hover_move_policy, HoverMovePolicy::PreserveAll);
    }

    #[test]
    fn precise_anchor_correction_defaults_off_and_round_trips() {
        let defaults = Config::default();
        assert!(!defaults.precise_anchor_correction_enabled);

        let mut configured = defaults;
        configured.precise_anchor_correction_enabled = true;
        let raw = toml::to_string(&configured).expect("config should serialize");
        let restored = toml::from_str::<Config>(&raw).expect("config should deserialize");

        assert!(restored.precise_anchor_correction_enabled);
    }

    #[test]
    fn old_config_leaves_precise_anchor_correction_disabled() {
        let config = Config::default();
        let raw = toml::to_string_pretty(&config).expect("config should serialize");
        let mut table = toml::from_str::<toml::Table>(&raw).expect("config should be a table");
        table.remove("precise_anchor_correction_enabled");
        let old_raw = toml::to_string(&table).expect("old config should serialize");
        let restored = toml::from_str::<Config>(&old_raw).expect("old config should deserialize");

        assert!(!restored.precise_anchor_correction_enabled);
    }

    #[test]
    fn stroke_smoothing_defaults_off_and_round_trips() {
        let defaults = Config::default();
        assert!(!defaults.stroke_smoothing_enabled);

        let mut configured = defaults;
        configured.stroke_smoothing_enabled = true;
        let raw = toml::to_string(&configured).expect("config should serialize");
        let restored = toml::from_str::<Config>(&raw).expect("config should deserialize");

        assert!(restored.stroke_smoothing_enabled);
    }

    #[test]
    fn old_config_leaves_stroke_smoothing_disabled() {
        let config = Config::default();
        let raw = toml::to_string_pretty(&config).expect("config should serialize");
        let mut table = toml::from_str::<toml::Table>(&raw).expect("config should be a table");
        table.remove("stroke_smoothing_enabled");
        let old_raw = toml::to_string(&table).expect("old config should serialize");
        let restored = toml::from_str::<Config>(&old_raw).expect("old config should deserialize");

        assert!(!restored.stroke_smoothing_enabled);
    }

    #[test]
    fn update_channel_defaults_to_stable_and_round_trips() {
        let defaults = Config::default();
        assert_eq!(defaults.update_channel, UpdateChannel::Stable);

        let mut configured = defaults;
        configured.update_channel = UpdateChannel::Prerelease;
        let raw = toml::to_string(&configured).expect("config should serialize");
        assert!(raw.contains("update_channel = \"prerelease\""));
        let restored = toml::from_str::<Config>(&raw).expect("config should deserialize");
        assert_eq!(restored.update_channel, UpdateChannel::Prerelease);
    }

    #[test]
    fn old_config_stays_on_the_stable_update_channel() {
        let config = Config::default();
        let raw = toml::to_string_pretty(&config).expect("config should serialize");
        let mut table = toml::from_str::<toml::Table>(&raw).expect("config should be a table");
        table.remove("update_channel");
        let old_raw = toml::to_string(&table).expect("old config should serialize");
        let restored = toml::from_str::<Config>(&old_raw).expect("old config should deserialize");

        assert_eq!(restored.update_channel, UpdateChannel::Stable);
    }

    #[test]
    fn pointer_output_defaults_to_pen_and_round_trips() {
        let defaults = Config::default();
        assert_eq!(defaults.pointer_output, PointerOutput::Pen);
        assert_eq!(
            PointerOutput::try_from(PointerOutput::Pen.as_u8()),
            Ok(PointerOutput::Pen)
        );
        assert_eq!(
            PointerOutput::try_from(PointerOutput::Mouse.as_u8()),
            Ok(PointerOutput::Mouse)
        );
        assert!(PointerOutput::try_from(2).is_err());

        let mut configured = defaults;
        configured.pointer_output = PointerOutput::Mouse;
        let raw = toml::to_string(&configured).expect("config should serialize");
        assert!(raw.contains("pointer_output = \"mouse\""));
        let restored = toml::from_str::<Config>(&raw).expect("config should deserialize");
        assert_eq!(restored.pointer_output, PointerOutput::Mouse);
    }

    #[test]
    fn old_config_defaults_to_pen_output() {
        let config = Config::default();
        let raw = toml::to_string_pretty(&config).expect("config should serialize");
        let mut table = toml::from_str::<toml::Table>(&raw).expect("config should be a table");
        table.remove("pointer_output");
        let old_raw = toml::to_string(&table).expect("old config should serialize");
        let restored = toml::from_str::<Config>(&old_raw).expect("old config should deserialize");

        assert_eq!(restored.pointer_output, PointerOutput::Pen);
    }

    #[test]
    fn normalize_removes_four_tap_overrides_from_all_profiles() {
        let mut config = Config::default();
        let four_tap = BindingId::StylusTrigger(StylusTrigger::FourTap);
        config.shortcut_profile.set_custom_binding(
            four_tap,
            ShortcutAction::TriggerChord(vec![KeyCode::Delete]),
        );

        config.shortcut_presets.create("测试预设".to_string());
        config
            .shortcut_presets
            .active_mut()
            .expect("created preset should be active")
            .profile
            .set_custom_binding(
                four_tap,
                ShortcutAction::TriggerChord(vec![KeyCode::Delete]),
            );

        config.normalize();

        assert!(
            !config
                .shortcut_profile
                .custom_bindings
                .contains_key(&four_tap)
        );
        assert!(
            config
                .shortcut_presets
                .presets
                .iter()
                .all(|preset| !preset.profile.custom_bindings.contains_key(&four_tap))
        );
    }
}
