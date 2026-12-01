//! Installed runtimes, keyed by the stable runtime id in a request's runtime ref.
//!
//! The registry no longer decides what a board can host: it holds whatever the
//! deployment injected. "Which stack on which board" is a deployment decision,
//! not a code change.

use rvbench_worker_contract::{JobRequest, RejectReason, runtime_ref, split_runtime_ref};

use crate::provider::RuntimeProvider;

/// The providers this deployment installed, in injection order.
pub struct Registry {
    providers: Vec<Box<dyn RuntimeProvider>>,
}

impl Registry {
    pub fn new(providers: Vec<Box<dyn RuntimeProvider>>) -> Self {
        Self { providers }
    }

    pub fn all(&self) -> impl Iterator<Item = &dyn RuntimeProvider> {
        self.providers.iter().map(|provider| provider.as_ref())
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// A version pin in the ref never changes which provider runs it; only the
    /// id selects. Unknown ids are the manager's signal that this stack is absent.
    pub fn select(&self, request: &JobRequest) -> Result<&dyn RuntimeProvider, RejectReason> {
        let reference = runtime_ref(request);
        let (id, _) = split_runtime_ref(&reference);
        self.all()
            .find(|provider| provider.id() == id)
            .ok_or(RejectReason::RuntimeNotInstalled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Prepared;
    use anyhow::Result;
    use rvbench_metal_interface::{CommandHost, Deadline, Requirement};
    use rvbench_worker_contract::{
        EXAMPLE_JOB, JobRequest, KernelImplementation, PhaseResult, RUNTIME_EP, RUNTIME_TRITON,
        SourceKind,
    };
    use std::path::Path;

    /// A provider whose identity is configurable and whose phase methods are not
    /// exercised: the registry only routes by id, so the bodies never run here.
    struct FakeProvider {
        id: &'static str,
        version: &'static str,
        implementation: Option<KernelImplementation>,
        source_kinds: Vec<SourceKind>,
    }

    impl FakeProvider {
        fn new(
            id: &'static str,
            version: &'static str,
            implementation: Option<KernelImplementation>,
            source_kinds: Vec<SourceKind>,
        ) -> Self {
            Self {
                id,
                version,
                implementation,
                source_kinds,
            }
        }
    }

    impl RuntimeProvider for FakeProvider {
        fn id(&self) -> &str {
            self.id
        }
        fn version(&self) -> &str {
            self.version
        }
        fn implementation(&self) -> Option<KernelImplementation> {
            self.implementation.clone()
        }
        fn source_kinds(&self) -> &[SourceKind] {
            &self.source_kinds
        }
        fn accepts(&self, _request: &JobRequest) -> Result<()> {
            Ok(())
        }
        fn probe(&self, _host: &dyn CommandHost, _dir: &Path) -> Result<crate::provider::Probe> {
            unreachable!("the registry never probes")
        }
        fn prepare(
            &self,
            _request: &JobRequest,
            _host: &dyn CommandHost,
            _dir: &Path,
            _deadline: Deadline,
        ) -> Result<Prepared> {
            unreachable!("the registry never prepares")
        }
        fn evaluate(
            &self,
            _request: &JobRequest,
            _host: &dyn CommandHost,
            _prepared: &Prepared,
        ) -> Result<PhaseResult> {
            unreachable!("the registry never evaluates")
        }
    }

    fn ep() -> Box<dyn RuntimeProvider> {
        Box::new(FakeProvider::new(
            RUNTIME_EP,
            "0.1.0",
            Some(KernelImplementation::NativeC),
            vec![SourceKind::C],
        ))
    }

    fn triton(version: &'static str) -> Box<dyn RuntimeProvider> {
        Box::new(FakeProvider::new(
            RUNTIME_TRITON,
            version,
            Some(KernelImplementation::Triton),
            vec![SourceKind::Python, SourceKind::Triton],
        ))
    }

    fn request(runtime: Option<&str>) -> JobRequest {
        let mut request: JobRequest = serde_json::from_str(EXAMPLE_JOB).unwrap();
        request.runtime = runtime.map(str::to_string);
        request
    }

    #[test]
    fn runtime_ref_selects_its_provider() {
        let registry = Registry::new(vec![ep(), triton("0.3.1")]);
        assert_eq!(
            registry.select(&request(Some(RUNTIME_EP))).unwrap().id(),
            RUNTIME_EP
        );
        assert_eq!(
            registry
                .select(&request(Some(RUNTIME_TRITON)))
                .unwrap()
                .id(),
            RUNTIME_TRITON
        );
        // A version pin does not change the selected provider.
        let pinned = format!("{RUNTIME_TRITON}@0.3");
        assert_eq!(
            registry.select(&request(Some(&pinned))).unwrap().id(),
            RUNTIME_TRITON
        );
        // Legacy requests keep their implicit runtime.
        assert_eq!(
            registry.select(&request(None)).unwrap().id(),
            RUNTIME_TRITON
        );
    }

    #[test]
    fn an_unconfigured_stack_is_reported_as_not_installed() {
        // Same request, but this deployment never injected that stack.
        let registry = Registry::new(vec![ep(), triton("0.3.1")]);
        let rejected = registry
            .select(&request(Some("not-installed-runtime")))
            .err();
        assert_eq!(rejected, Some(RejectReason::RuntimeNotInstalled));
        assert_eq!(registry.all().count(), 2);
        assert!(!registry.is_empty());
        assert!(Registry::new(Vec::new()).is_empty());
    }

    /// The trait must stay implementable from outside this crate: nothing in the
    /// three phase signatures may name a worker type. A crate that has to import
    /// the engine cannot be built on its own, which is what blocks splitting a
    /// stack out.
    #[test]
    fn the_trait_signatures_only_mention_portable_types() {
        use crate::provider::{Prepared, Probe};

        fn _assert_signature<P: RuntimeProvider>(
            provider: &P,
            host: &dyn CommandHost,
            dir: &Path,
            prepared: &Prepared,
            deadline: Deadline,
            request: &JobRequest,
        ) {
            let _: &str = provider.id();
            let _: &str = provider.version();
            let _: &[Requirement] = provider.requirements();
            let _: Result<Probe, _> = provider.probe(host, dir);
            let _: Result<Prepared, _> = provider.prepare(request, host, dir, deadline);
            let _: Result<PhaseResult, _> = provider.evaluate(request, host, prepared);
        }
    }
}
