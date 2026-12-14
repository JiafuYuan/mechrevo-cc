use windows::core::{BSTR, PCWSTR, VARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Variant::{VariantToInt32, VariantToUInt32};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_RETURN_WBEM_COMPLETE,
    WBEM_GENERIC_FLAG_TYPE,
};

const CLASS_NAME: &str = "PowerSwitchInterface";
const INSTANCE_PATH: &str =
    "PowerSwitchInterface.InstanceName='ACPI\\PNP0C14\\IP3POWERSWITCH_0'";

#[derive(Debug, Clone, Default)]
pub struct HardwareCapabilities {
    pub mode_num: i32,
    pub fan_num: i32,
    pub support_gpu: bool,
    pub support_cpu_turbo: bool,
}

#[derive(Debug, Clone, Default)]
pub struct HardwareStatus {
    pub connected: bool,
    pub error_msg: Option<String>,
    pub power_mode: i32, // 0=均衡, 1=性能, 2=节能, -1=未知
    pub cpu_temp: u32,
    pub fan1_rpm: u32,
    pub fan2_rpm: u32,
    pub cpu_turbo_on: bool,
    pub osd_on: bool,
}

pub struct WmiHardware {
    svc: IWbemServices,
    class_obj: IWbemClassObject,
}

impl WmiHardware {
    pub fn connect() -> Result<Self, String> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let locator: IWbemLocator =
                CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("CoCreateInstance WbemLocator failed: {e}"))?;

            let svc = locator
                .ConnectServer(
                    &BSTR::from("root\\WMI"),
                    &BSTR::new(),
                    &BSTR::new(),
                    &BSTR::new(),
                    0,
                    &BSTR::new(),
                    None,
                )
                .map_err(|e| format!("ConnectServer root\\WMI failed: {e}"))?;

            let _ = CoSetProxyBlanket(
                &svc,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            );

            let mut class_obj: Option<IWbemClassObject> = None;
            svc.GetObject(
                &BSTR::from(CLASS_NAME),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                Some(&mut class_obj),
                None,
            )
            .map_err(|e| format!("GetObject {CLASS_NAME} failed (需要管理员权限或设备不支持): {e}"))?;

            let class_obj = class_obj.ok_or_else(|| "PowerSwitchInterface class is null".to_string())?;
            Ok(Self { svc, class_obj })
        }
    }

    fn exec_method(
        &self,
        method_name: &str,
        params: &[(&str, i32)],
    ) -> Result<IWbemClassObject, String> {
        unsafe {
            let method_wide: Vec<u16> = method_name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut in_params_def: Option<IWbemClassObject> = None;
            self.class_obj
                .GetMethod(PCWSTR(method_wide.as_ptr()), 0, &mut in_params_def, std::ptr::null_mut())
                .map_err(|e| format!("GetMethod {method_name} failed: {e}"))?;

            let in_instance = if !params.is_empty() {
                if let Some(def) = in_params_def {
                    let inst = def
                        .SpawnInstance(0)
                        .map_err(|e| format!("SpawnInstance {method_name} failed: {e}"))?;
                    for (k, v) in params {
                        let k_wide: Vec<u16> = k.encode_utf16().chain(std::iter::once(0)).collect();
                        let var = VARIANT::from(*v);
                        inst.Put(PCWSTR(k_wide.as_ptr()), 0, &var, 0)
                            .map_err(|e| format!("Put {k}={v} failed: {e}"))?;
                    }
                    Some(inst)
                } else {
                    None
                }
            } else {
                None
            };

            let mut out_params: Option<IWbemClassObject> = None;
            self.svc
                .ExecMethod(
                    &BSTR::from(INSTANCE_PATH),
                    &BSTR::from(method_name),
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    in_instance.as_ref(),
                    Some(&mut out_params),
                    None,
                )
                .map_err(|e| format!("ExecMethod {method_name} failed: {e}"))?;

            out_params.ok_or_else(|| format!("ExecMethod {method_name} returned null out_params"))
        }
    }

    fn get_u32_prop(obj: &IWbemClassObject, name: &str) -> Result<u32, String> {
        unsafe {
            let name_wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut var = VARIANT::default();
            obj.Get(PCWSTR(name_wide.as_ptr()), 0, &mut var, None, None)
                .map_err(|e| format!("Get prop {name} failed: {e}"))?;

            VariantToUInt32(&var)
                .or_else(|_| VariantToInt32(&var).map(|v| v as u32))
                .or_else(|_| {
                    let s = var.to_string();
                    s.trim()
                        .parse::<u32>()
                        .map_err(|_| windows::core::Error::from_win32())
                })
                .map_err(|e| format!("Variant convert {name} failed: {e}"))
        }
    }

    pub fn query_capabilities(&self) -> HardwareCapabilities {
        let mode_num = self.get_feature_value(2).unwrap_or(3);
        let fan_num = self.get_feature_value(3).unwrap_or(2);
        let support_gpu = self.get_feature_value(4).unwrap_or(1) == 1;
        let support_cpu_turbo = self.get_feature_value(5).unwrap_or(0) == 1;
        HardwareCapabilities {
            mode_num: if mode_num <= 0 { 3 } else { mode_num },
            fan_num: if fan_num <= 0 { 2 } else { fan_num },
            support_gpu,
            support_cpu_turbo,
        }
    }

    pub fn get_power_mode(&self) -> Result<i32, String> {
        let out = self.exec_method("GetPowerMode", &[])?;
        let mode = Self::get_u32_prop(&out, "CurrentPowerMode")?;
        Ok(mode as i32)
    }

    pub fn set_power_mode(&self, mode: i32) -> Result<i32, String> {
        let out = self.exec_method("SetPowerMode", &[("PowerMode", mode)])?;
        Ok(Self::get_u32_prop(&out, "ResultStatus").unwrap_or(0) as i32)
    }

    pub fn get_feature_value(&self, reserved1: i32) -> Result<i32, String> {
        let out = self.exec_method(
            "GetFeatureValue",
            &[
                ("Reserved1", reserved1),
                ("Reserved2", 0),
                ("Reserved3", 0),
                ("Reserved4", 0),
            ],
        )?;
        Ok(Self::get_u32_prop(&out, "ResultStatus")? as i32)
    }

    pub fn set_feature_value(&self, par1: i32, par2: i32) -> Result<i32, String> {
        let out = self.exec_method(
            "SetFeatureValue",
            &[
                ("Reserved1", par1),
                ("Reserved2", par2),
                ("Reserved3", 0),
                ("Reserved4", 0),
            ],
        )?;
        Ok(Self::get_u32_prop(&out, "ResultStatus").unwrap_or(0) as i32)
    }

    pub fn get_fan_rpm(&self) -> Result<(u32, u32), String> {
        let out = self.exec_method("GetFanControl", &[("FanNumber", 1)])?;
        let raw = Self::get_u32_prop(&out, "FanDuty")?;
        let mut fan1 = raw & 0xFFFF;
        let mut fan2 = (raw >> 16) & 0xFFFF;
        if fan1 == 8000 || fan1 == 0xFFFF {
            fan1 = 0;
        }
        if fan2 == 8000 || fan2 == 0xFFFF {
            fan2 = 0;
        }
        Ok((fan1, fan2))
    }

    pub fn set_fan_control(&self, fan_number: i32, duty: i32) -> Result<i32, String> {
        let out = self.exec_method(
            "SetFanControl",
            &[("FanNumber", fan_number), ("FanDuty", duty)],
        )?;
        Ok(Self::get_u32_prop(&out, "ResultStatus").unwrap_or(0) as i32)
    }

    pub fn get_hw_temp(&self) -> Result<u32, String> {
        let out = self.exec_method("GetHwTemp", &[("HwTempType", 1)])?;
        let raw = Self::get_u32_prop(&out, "Temp")?;
        Ok(raw & 0xFF)
    }

    pub fn poll_status(&self) -> HardwareStatus {
        let power_mode = self.get_power_mode().unwrap_or(-1);
        let cpu_temp = self.get_hw_temp().unwrap_or(0);
        let (fan1_rpm, fan2_rpm) = self.get_fan_rpm().unwrap_or((0, 0));
        let feat_bits = self.get_feature_value(1).unwrap_or(0) as u32;
        // Original code unpacked 8-bit binary string MSB..LSB:
        // bit 4 (index 3) = cpu_turbo_flag, bit 0 (index 7) = OSDFlag
        let cpu_turbo_on = ((feat_bits >> 4) & 1) == 1;
        let osd_on = (feat_bits & 1) == 1;

        HardwareStatus {
            connected: true,
            error_msg: None,
            power_mode,
            cpu_temp,
            fan1_rpm,
            fan2_rpm,
            cpu_turbo_on,
            osd_on,
        }
    }
}
