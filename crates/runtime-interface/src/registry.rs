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
    ///
    /// 契约 1.5.0：请求必须显式声明 runtime；`None` 不再回落到任何默认 runtime，
    /// 直接按"本部署没有可放置的 runtime"拒绝。
    pub fn select(&self, request: &JobRequest) -> Result<&dyn RuntimeProvider, RejectReason> {
        let reference = runtime_ref(request).ok_or(RejectReason::RuntimeNotInstalled)?;
        let (id, _) = split_runtime_ref(reference);
        self.all()
            .find(|provider| provider.id() == id)
            .ok_or(RejectReason::RuntimeNotInstalled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use rvbench_metal_interface::{CommandHost, Deadline, Requirement};
    use rvbench_worker_contract::{
        EXAMPLE_JOB, JobRequest, RUNTIME_LLVM, RUNTIME_TRITON, SourceKind,
    };
    use std::path::Path;

    use crate::provider::{Build, Install, Probe, RuntimeFailure, RuntimeProvider};

    /// A provider whose identity is configurable and whose phase methods are not
    /// exercised: the registry only routes by id, so the bodies never run here.
    struct FakeProvider {
        id: &'static str,
        version: &'static str,
        entry_abi: &'static str,
        source_kinds: Vec<SourceKind>,
    }

    impl FakeProvider {
        fn new(
            id: &'static str,
            version: &'static str,
            entry_abi: &'static str,
            source_kinds: Vec<SourceKind>,
        ) -> Self {
            Self {
                id,
                version,
                entry_abi,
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
        fn source_kinds(&self) -> &[SourceKind] {
            &self.source_kinds
        }
        fn entry_abi(&self) -> &'static str {
            self.entry_abi
        }
        fn accepts(&self, _request: &JobRequest) -> Result<(), RuntimeFailure> {
            Ok(())
        }
        fn probe(
            &self,
            _host: &dyn CommandHost,
            _dir: &Path,
            _install: Option<&Install>,
            _deadline: Deadline,
        ) -> Result<Probe, RuntimeFailure> {
            unreachable!("the registry never probes")
        }
        fn build(
            &self,
            _request: &JobRequest,
            _host: &dyn CommandHost,
            _dir: &Path,
            _install: &Install,
            _deadline: Deadline,
        ) -> Result<Build, RuntimeFailure> {
            unreachable!("the registry never builds")
        }
    }

    fn llvm() -> Box<dyn RuntimeProvider> {
        Box::new(FakeProvider::new(
            RUNTIME_LLVM,
            "0.1.0",
            "c",
            vec![SourceKind::C],
        ))
    }

    fn triton(version: &'static str) -> Box<dyn RuntimeProvider> {
        Box::new(FakeProvider::new(
            RUNTIME_TRITON,
            version,
            "python",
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
        let registry = Registry::new(vec![llvm(), triton("0.3.1")]);
        assert_eq!(
            registry.select(&request(Some(RUNTIME_LLVM))).unwrap().id(),
            RUNTIME_LLVM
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
        // 契约 1.5.0：没有声明 runtime 的请求不再有隐式默认，直接拒绝。
        assert_eq!(
            registry.select(&request(None)).err(),
            Some(RejectReason::RuntimeNotInstalled)
        );
    }

    #[test]
    fn an_unconfigured_stack_is_reported_as_not_installed() {
        // Same request, but this deployment never injected that stack.
        let registry = Registry::new(vec![llvm(), triton("0.3.1")]);
        let rejected = registry
            .select(&request(Some("not-installed-runtime")))
            .err();
        assert_eq!(rejected, Some(RejectReason::RuntimeNotInstalled));
        assert_eq!(registry.all().count(), 2);
        assert!(!registry.is_empty());
        assert!(Registry::new(Vec::new()).is_empty());
    }

    /// The trait must stay implementable from outside this crate: nothing in the
    /// probe/build signatures may name a worker / engine / board type.
    #[test]
    fn the_trait_signatures_only_mention_portable_types() {
        use crate::provider::{Build, Install, Probe};

        fn _assert_signature<P: RuntimeProvider>(
            provider: &P,
            host: &dyn CommandHost,
            dir: &Path,
            install: &Install,
            deadline: Deadline,
            request: &JobRequest,
        ) {
            let _: &str = provider.id();
            let _: &str = provider.version();
            let _: &[Requirement] = provider.requirements();
            let _: Result<Probe, RuntimeFailure> =
                provider.probe(host, dir, Some(install), deadline);
            let _: Result<Probe, RuntimeFailure> = provider.probe(host, dir, None, deadline);
            let _: Result<Build, RuntimeFailure> =
                provider.build(request, host, dir, install, deadline);
        }
    }
}
