//! Provider-specific request settings and their stable assessment identity.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    limits::RuleLimits,
    policy::{PathVerifyOverride, validate_path_overrides, validate_verify},
};

use super::{ProviderProfile, RpcFailure, digest_json};

#[derive(Clone, Debug)]
pub(super) struct Configuration {
    pub(super) verify: RuleLimits,
    pub(super) overrides: Vec<PathVerifyOverride>,
    pub(super) digest: String,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FastConfiguration {
    verify: RuleLimits,
    overrides: Vec<PathVerifyOverride>,
}

pub(super) fn resolve(
    value: Option<&Value>,
    profile: ProviderProfile,
) -> Result<Configuration, RpcFailure> {
    let empty = json!({});
    let value = value.unwrap_or(&empty);
    let object = value
        .as_object()
        .ok_or_else(|| RpcFailure::input("configuration must be an object"))?;
    let (verify, overrides) = if profile == ProviderProfile::Fast {
        let settings: FastConfiguration = serde_json::from_value(value.clone())
            .map_err(|error| RpcFailure::input(format!("invalid configuration: {error}")))?;
        validate_verify(&settings.verify)
            .map_err(|error| RpcFailure::input(format!("invalid configuration: {error:#}")))?;
        validate_path_overrides(&settings.overrides, settings.verify)
            .map_err(|error| RpcFailure::input(format!("invalid configuration: {error:#}")))?;
        (settings.verify, settings.overrides)
    } else {
        if !object.is_empty() {
            return Err(RpcFailure::input(format!(
                concat!(
                    "{} accepts only an empty configuration object; ",
                    "native project settings come from captured workspace inputs"
                ),
                profile.provider_id()
            )));
        }
        (RuleLimits::default(), Vec::new())
    };
    let settings = if profile == ProviderProfile::Fast {
        if overrides.is_empty() {
            json!({ "verify": verify })
        } else {
            json!({ "verify": verify, "overrides": overrides })
        }
    } else {
        empty
    };
    let digest = digest_json(&json!({
        "provider": profile.provider_id(),
        "capabilityVersion": super::CAPABILITY_VERSION,
        "configuration": settings
    }))?;
    Ok(Configuration {
        verify,
        overrides,
        digest,
    })
}

/// Computes the identity a bundled provider must report for requested settings.
pub(crate) fn expected_digest(
    value: Option<&Value>,
    profile: ProviderProfile,
) -> Result<String, RpcFailure> {
    resolve(value, profile).map(|configuration| configuration.digest)
}
