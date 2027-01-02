//! Native execution of generated local deployments and TCP members.
use super::RunnerCli;
use anyhow::{ensure, Result};
use boomerang_hosted::{DeploymentRunner, EnclaveReport, NativeClock};
use boomerang_runtime::{
    execution::{
        deployment::{PrepareDeployment, PreparedDeployment},
        setup::{ExecutionProfile, Pacing},
    },
    time::ExecutionEpoch,
};

fn profile() -> ExecutionProfile {
    ExecutionProfile {
        epoch: ExecutionEpoch(1),
        pacing: Pacing::Native,
        physical_mapping: true,
        allow_execute_late: false,
    }
}

fn report(name: &str, execution: &EnclaveReport) {
    let commitments: u64 = execution
        .effects
        .values()
        .map(|effect| effect.commitments)
        .sum();
    println!("{name}: Graceful ({commitments} committed effects)");
}

impl RunnerCli {
    /// Drive a self-contained local deployment. Explicit producers use DeploymentRunner directly.
    pub fn run_generated<P: PrepareDeployment + PreparedDeployment<DeploymentRunner>>(
        self,
    ) -> Result<()> {
        for (selected, option) in [
            (self.graph_only(), "--reaction-graph"),
            (
                self.reaction_graph_layout.is_some(),
                "--reaction-graph-layout",
            ),
            (self.runner.fast_forward, "--fast-forward"),
            (self.runner.timeout.is_some(), "--timeout"),
            (self.runner.print_debug_info, "--print-debug-info"),
        ] {
            ensure!(
                !selected,
                "{option} is unsupported for generated deployments"
            );
        }
        let _diagnostics = self.runner.diagnostics.start()?;
        let parts = P::prepare(profile())?;
        let mut deployment = DeploymentRunner::new(Default::default());
        let _inputs = deployment.add_prepared_deployment(parts, NativeClock::new())?;
        for (enclave, worker) in deployment.run().check_completion()?.workers {
            report(enclave.as_str(), &worker.execution);
        }
        Ok(())
    }
}

#[cfg(feature = "federated-runner")]
impl super::Runner {
    /// Inspect a compiled member without initialization, or run it against the selected RTI.
    pub fn run_federate<P: boomerang_hosted::federated::PrepareFederate>(
        address: Option<std::net::SocketAddr>,
    ) -> Result<()> {
        let Some(address) = address else {
            let identity = P::contract().handshake(P::MEMBER)?;
            println!("member={} enclaves={:?}", identity.member, P::ENCLAVES);
            println!(
                "coordination={:?} mapping={:?}",
                identity.coordination, identity.mapping
            );
            return Ok(());
        };
        let member = P::prepare(profile())?;
        let result = boomerang_hosted::FederateRunner::default().run(member, address);
        for (enclave, execution) in result.check_completion()?.enclaves {
            report(enclave.as_str(), &execution);
        }
        Ok(())
    }
}
