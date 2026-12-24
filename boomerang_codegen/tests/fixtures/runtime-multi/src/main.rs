//! The concrete application selects native execution; generated output contains no native adapter dependency.
#[cfg(not(any(feature = "route-less", feature = "fanout", feature = "single-enclave")))]
fn main() {
    match std::env::args().nth(1).as_deref().unwrap_or("trace") {
        "trace" => generated_runtime_multi::scenarios::trace(),
        "dependency-failure" => generated_runtime_multi::scenarios::dependency_failure(),
        "capacity-failure" => generated_runtime_multi::scenarios::capacity_failure(),
        "physical-failure" => generated_runtime_multi::scenarios::physical_failure(),
        "rejected-setup" => generated_runtime_multi::scenarios::rejected_setup(),
        case => panic!("unknown multi-Enclave scenario: {case}"),
    }
}

#[cfg(all(
    feature = "fanout",
    not(any(feature = "route-less", feature = "single-enclave"))
))]
fn main() {
    generated_runtime_multi::fanout::trace();
}

#[cfg(all(feature = "route-less", not(feature = "single-enclave")))]
fn main() {
    generated_runtime_multi::route_less::trace();
}

#[cfg(feature = "single-enclave")]
fn main() {
    generated_runtime_multi::single::trace();
}
