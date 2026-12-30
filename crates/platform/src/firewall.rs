//! Application-specific LAN rules. COM interfaces never outlive the calling apartment.

use crate::{
    Error, Result,
    paths::ProtectedDirectory,
    status::{FirewallRuleState, FirewallStatus},
};
use std::{marker::PhantomData, path::Path, rc::Rc};
use windows::{
    Win32::{
        Foundation::{RPC_E_CHANGED_MODE, VARIANT_TRUE},
        NetworkManagement::WindowsFirewall::{
            INetFwPolicy2, INetFwRule, INetFwRules, NET_FW_ACTION_ALLOW, NET_FW_IP_PROTOCOL_TCP,
            NET_FW_IP_PROTOCOL_UDP, NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE,
            NET_FW_RULE_DIR_IN, NetFwPolicy2, NetFwRule,
        },
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, IDispatch,
            },
            Ole::IEnumVARIANT,
            Variant::VARIANT,
        },
    },
    core::{BSTR, Interface},
};

const PROFILES: i32 = NET_FW_PROFILE2_DOMAIN.0 | NET_FW_PROFILE2_PRIVATE.0;
const GROUP: &str = "Mihomo Windows Service";
const SUBNET: &str = "LocalSubnet";

struct Apartment {
    initialized: bool,
    _thread: PhantomData<Rc<()>>,
}

impl Apartment {
    fn enter() -> Result<Self> {
        // SAFETY: Null reserved parameter. This guard cannot migrate to another thread.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if result != RPC_E_CHANGED_MODE {
            result.ok()?;
        }
        Ok(Self {
            initialized: result.is_ok(),
            _thread: PhantomData,
        })
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Balance S_OK and S_FALSE on the exact initializing thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct Spec {
    name: String,
    protocol: i32,
}

struct Match {
    rule: Option<INetFwRule>,
    state: FirewallRuleState,
}

impl Default for Match {
    fn default() -> Self {
        Self {
            rule: None,
            state: FirewallRuleState::Missing,
        }
    }
}

/// All calls are synchronous. Open one instance per COM thread.
pub struct Firewall {
    rules: INetFwRules,
    _apartment: Apartment,
    application: BSTR,
    specs: [Spec; 2],
}

impl Firewall {
    /// # Errors
    /// Propagates COM initialization, activation and path encoding errors.
    pub fn open(install: &ProtectedDirectory) -> Result<Self> {
        Self::for_application(&install.path().join("mihomo.exe"), "Mihomo Service")
    }

    /// Remove only the packaged rules, even if the executable directory was deleted.
    ///
    /// # Errors
    /// Rejects collisions or a different program path, protocol or scope.
    pub fn remove_packaged() -> Result<FirewallStatus> {
        let exe = crate::paths::program_files()?.join(r"Mihomo\core\mihomo.exe");
        Self::for_application(&exe, "Mihomo Service")?.remove()
    }

    pub(crate) fn for_application(path: &Path, prefix: &str) -> Result<Self> {
        let application = BSTR::from(path.to_str().ok_or(Error::Invalid("application path"))?);
        let apartment = Apartment::enter()?;
        // SAFETY: The current apartment is initialized. The class supports INetFwPolicy2.
        let policy: INetFwPolicy2 =
            unsafe { CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)? };
        // SAFETY: The policy interface belongs to this apartment and is still live.
        let rules = unsafe { policy.Rules()? };
        let specs = [
            Spec {
                name: format!("{prefix} inbound TCP"),
                protocol: NET_FW_IP_PROTOCOL_TCP.0,
            },
            Spec {
                name: format!("{prefix} inbound UDP"),
                protocol: NET_FW_IP_PROTOCOL_UDP.0,
            },
        ];
        Ok(Self {
            rules,
            _apartment: apartment,
            application,
            specs,
        })
    }

    fn classify(&self, rule: &INetFwRule, spec: &Spec) -> Result<FirewallRuleState> {
        // SAFETY: The rule and all returned COM properties belong to this live apartment.
        let app = unsafe { rule.ApplicationName()? };
        // SAFETY: The enumerated rule is still owned on this thread.
        let group = unsafe { rule.Grouping()? };
        // SAFETY: Synchronous getter on the live rule.
        let protocol = unsafe { rule.Protocol()? };
        // SAFETY: Synchronous getter on the live rule.
        let direction = unsafe { rule.Direction()? };
        // SAFETY: Synchronous getter on the live rule.
        let action = unsafe { rule.Action()? };
        // SAFETY: Synchronous getter on the live rule.
        let profiles = unsafe { rule.Profiles()? };
        // SAFETY: The returned BSTR is managed by the binding.
        let remote = unsafe { rule.RemoteAddresses()? };
        // SAFETY: Synchronous getter on the live rule.
        let edge = unsafe { rule.EdgeTraversal()? };
        if app != self.application
            || group != GROUP
            || protocol != spec.protocol
            || direction != NET_FW_RULE_DIR_IN
            || action != NET_FW_ACTION_ALLOW
            || profiles != PROFILES
            || !remote.to_string().eq_ignore_ascii_case(SUBNET)
            || edge.as_bool()
        {
            return Ok(FirewallRuleState::Conflicting);
        }
        // SAFETY: Synchronous getter on the live rule.
        let enabled = unsafe { rule.Enabled()? };
        Ok(if enabled.as_bool() {
            FirewallRuleState::Enabled
        } else {
            FirewallRuleState::Disabled
        })
    }

    fn scan(&self) -> Result<[Match; 2]> {
        let mut matches: [Match; 2] = Default::default();
        // SAFETY: The collection is live in this apartment, and the enumerator is locally owned.
        let enumerator: IEnumVARIANT = unsafe { self.rules._NewEnum()? }.cast()?;
        loop {
            let mut item = [VARIANT::default()];
            let mut fetched = 0;
            // SAFETY: Exactly one initialized VARIANT slot and an independent count output.
            unsafe { enumerator.Next(&mut item, &raw mut fetched) }.ok()?;
            if fetched == 0 {
                break;
            }
            let rule: INetFwRule = IDispatch::try_from(&item[0])?.cast()?;
            // SAFETY: The rule was queried from this enumerator on the same thread.
            let name = unsafe { rule.Name()? }.to_string();
            for (spec, found) in self.specs.iter().zip(&mut matches) {
                if !name.eq_ignore_ascii_case(&spec.name) {
                    continue;
                }
                if found.state != FirewallRuleState::Missing || name != spec.name {
                    found.state = FirewallRuleState::Conflicting;
                } else {
                    found.state = self.classify(&rule, spec)?;
                    found.rule = Some(rule.clone());
                }
            }
        }
        Ok(matches)
    }

    fn add(&self, spec: &Spec) -> Result<()> {
        // SAFETY: This apartment is initialized and the requested class supports INetFwRule.
        let rule: INetFwRule = unsafe { CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)? };
        // SAFETY: The temporary name BSTR is valid through the synchronous setter.
        unsafe { rule.SetName(&BSTR::from(&spec.name))? };
        // SAFETY: The group BSTR lives through the call.
        unsafe { rule.SetGrouping(&BSTR::from(GROUP))? };
        // SAFETY: The service-pinned path is owned by self.
        unsafe { rule.SetApplicationName(&self.application)? };
        // SAFETY: Only the two defined protocol values are used.
        unsafe { rule.SetProtocol(spec.protocol)? };
        // SAFETY: Valid inbound direction on this new apartment-local rule.
        unsafe { rule.SetDirection(NET_FW_RULE_DIR_IN)? };
        // SAFETY: The profile mask consists of domain and private profiles only.
        unsafe { rule.SetProfiles(PROFILES)? };
        // SAFETY: The subnet BSTR lives through the synchronous call.
        unsafe { rule.SetRemoteAddresses(&BSTR::from(SUBNET))? };
        // SAFETY: The action is valid for the configured rule.
        unsafe { rule.SetAction(NET_FW_ACTION_ALLOW)? };
        // SAFETY: All required rule properties are set before enabling.
        unsafe { rule.SetEnabled(VARIANT_TRUE)? };
        // SAFETY: Both interfaces are live in this apartment through the Add call.
        unsafe { self.rules.Add(&rule)? };
        Ok(())
    }

    /// # Errors
    /// Propagates enumeration and rule query errors.
    pub fn query(&self) -> Result<FirewallStatus> {
        let [tcp, udp] = self.scan()?;
        Ok(FirewallStatus {
            inbound_tcp: tcp.state,
            inbound_udp: udp.state,
        })
    }

    fn change(&self, enable: bool) -> Result<FirewallStatus> {
        let matches = self.scan()?;
        if matches
            .iter()
            .any(|m| m.state == FirewallRuleState::Conflicting)
        {
            return Err(Error::Conflict("firewall rule name or scope"));
        }
        for (spec, found) in self.specs.iter().zip(matches) {
            match (enable, found.rule) {
                (true, None) => self.add(spec)?,
                (true, Some(rule)) if found.state == FirewallRuleState::Disabled => {
                    // SAFETY: The unique matching rule is owned and validated in this apartment.
                    unsafe { rule.SetEnabled(VARIANT_TRUE)? };
                }
                (false, Some(_)) => {
                    // SAFETY: The BSTR identifies the unique scoped rule and lives through Remove.
                    unsafe { self.rules.Remove(&BSTR::from(&spec.name))? };
                }
                _ => {}
            }
        }
        let expected = if enable {
            FirewallRuleState::Enabled
        } else {
            FirewallRuleState::Missing
        };
        let status = self.query()?;
        if status.inbound_tcp != expected || status.inbound_udp != expected {
            return Err(Error::Verification("firewall rules"));
        }
        Ok(status)
    }

    /// # Errors
    /// Rejects collisions and reports COM or verification failures.
    pub fn apply(&self) -> Result<FirewallStatus> {
        self.change(true)
    }

    /// # Errors
    /// Refuses to remove any rule when a name is ambiguous or the scope differs.
    pub fn remove(&self) -> Result<FirewallStatus> {
        self.change(false)
    }
}
