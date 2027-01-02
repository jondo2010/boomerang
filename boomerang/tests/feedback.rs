//! Isolated delivery verification at the scheduler acceptance boundary.
#![cfg(feature = "persistence")]
use anyhow::Result;
use boomerang::{
    prelude::*, runtime::Terminal, FeedbackPolicy, OnDifference, Recording, Replay, ReplayReport,
    ReplayStop, Validity,
};
use std::time::Duration;

#[derive(Default, Interface)]
#[interface(contract = "test.feedback", contract_version = 1)]
struct Ports {
    input: Input<u32>,
    output: Output<u32>,
}

#[derive(Reactor)]
#[reactor(interface = Ports, config = Option<u32>)]
struct Request {
    request: Option<u32>,
    received: Option<u32>,
}

#[reactions]
impl Request {
    #[init]
    fn new(request: Option<u32>) -> Self {
        Self {
            request,
            received: None,
        }
    }

    #[reaction(startup)]
    fn send(&self, mut output: Out<u32>) -> ReactionResult {
        if let Some(value) = self.request {
            output.set(value)?;
        }
        Ok(())
    }

    #[reaction]
    fn finish(&mut self, input: &u32, stop: Stop) -> ReactionResult {
        self.received = Some(*input);
        if self.request == Some(3) {
            return Err("rejected reply");
        }
        stop.request()
    }
}

#[derive(Default, Reactor)]
#[reactor(interface = Ports)]
struct Forward;

#[reactions]
impl Forward {
    #[reaction]
    fn forward(&self, input: &u32, mut output: Out<u32>) -> ReactionResult {
        output.set(*input)
    }
}

#[test]
fn immediate_feedback_blocks_consumption_and_reversed_precedence() -> Result<()> {
    let mut app = ApplicationBuilder::new("feedback")?;
    let client = app.component::<Request>("client", Some(1))?;
    let server = app.contract::<Ports>("server")?;
    app.connections([
        connect(&client.ports.output, &server.ports.input),
        connect(&server.ports.output, &client.ports.input),
    ])?;
    let reply = app.record_delivery(&client.ports.input)?;
    let request = app.record_publication(&client.ports.output)?;
    let app = app.finish()?;
    let boundary = app.boundary([client.id()])?;
    let reference = app
        .deployment()
        .bind::<Forward>(&server, ())?
        .record(
            Recording::persistent()
                .capture_boundary(&boundary)?
                .finish(),
        )
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    let isolated = || {
        app.deployment()
            .replay(Replay::from(&reference).boundary(&boundary))
    };
    let same = isolated()?.compile()?.run_logical(None)?;
    let report = same.replay_report().unwrap();
    assert_eq!(report.policy, FeedbackPolicy::Strict);
    assert_eq!(report.horizon, reference.complete_boundary()?);
    assert_eq!(report.stop, Some(ReplayStop::Shutdown));
    assert!(report.first_difference().is_none());
    assert_eq!(same.state::<Request>("client").unwrap().received, Some(1));
    assert!(same.into_recording().is_err());
    for actual in [Some(2), None] {
        let run = isolated()?
            .bind::<Request>(&client, actual)?
            .compile()?
            .run_logical(None)?;
        assert_eq!(run.terminal, Terminal::Aborted);
        assert_eq!(run.state::<Request>("client").unwrap().received, None);
        let report = run.replay_report().unwrap();
        assert_eq!(report.stop, Some(ReplayStop::Verification));
        assert!(report.feedback_stop && report.differences.is_empty());
        assert_eq!(report.last_completed, None);
        assert_eq!(
            report.difference(&request).unwrap().values::<u32>()?,
            (Some(&1), actual.as_ref())
        );
    }
    let delivery_only = app
        .deployment()
        .bind::<Forward>(&server, ())?
        .record(Recording::in_memory().capture(&reply))
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    for policy in [FeedbackPolicy::Strict, FeedbackPolicy::Validated] {
        let error = app
            .deployment()
            .replay(
                Replay::from(&delivery_only)
                    .boundary(&boundary)
                    .feedback(policy),
            )?
            .compile()
            .unwrap_err();
        assert!(format!("{error:#}").contains("client/output"));
    }
    let open = || {
        app.deployment().replay(
            Replay::from(&delivery_only)
                .boundary(&boundary)
                .feedback(FeedbackPolicy::OpenLoop),
        )
    };
    let run = open()?
        .bind::<Request>(&client, Some(2))?
        .compile()?
        .run_logical(None)?;
    assert_eq!(run.state::<Request>("client").unwrap().received, Some(1));
    assert_eq!(
        run.replay_report()
            .unwrap()
            .validity(reply.point().port(), Tag::ZERO),
        Validity::Unchecked
    );
    // Plain substitution has no verification dependency on the retained publication.
    app.deployment()
        .include_only([client.id()])?
        .replay_from(&reference)?
        .bind::<Forward>(&client, ())?
        .compile()?;
    // With no graph metadata, an opaque server can immediately return each request.
    let scenario = Recording::persistent()
        .capture(&reply)
        .scenario(&app)?
        .finish(Tag::new(Duration::ZERO, 1))?;
    let authored = || {
        app.deployment().replay(
            Replay::from(&scenario)
                .boundary(&boundary)
                .feedback(FeedbackPolicy::OpenLoop),
        )
    };
    assert!(authored()?.bind::<Forward>(&client, ())?.compile().is_err());
    let error = open()?.bind::<Forward>(&client, ())?.compile().unwrap_err();
    assert!(matches!(
        error.downcast_ref::<boomerang::builder::compiler::CompileError>(),
        Some(boomerang::builder::compiler::CompileError::ReactionCycle { .. })
    ));
    let detail = format!("{error:#}");
    assert!(
        detail.contains("cycle")
            && detail.contains("client/output")
            && detail.contains("client/input"),
        "{detail}"
    );
    assert!(isolated()?.include_only([client.id()]).is_err());
    assert!(app
        .deployment()
        .include_only([client.id(), server.id()])?
        .replay(Replay::from(&reference).boundary(&boundary))
        .is_err());
    assert!(isolated()?.guard_termination(&reference).is_err());
    assert!(app
        .deployment()
        .replay_from(&reference)?
        .replay(Replay::from(&reference).boundary(&boundary))
        .is_err());
    assert!(app
        .deployment()
        .replay(
            Replay::from(&delivery_only)
                .boundary(&boundary)
                .feedback(FeedbackPolicy::OpenLoop)
                .compare(&request)
        )
        .and_then(|d| d.compile())
        .is_err());
    Ok(())
}

#[test]
fn delayed_feedback_and_callback_error_keep_the_verified_prefix() -> Result<()> {
    let mut app = ApplicationBuilder::new("feedback")?;
    let client = app.component::<Request>("client", Some(1))?;
    let server = app.component::<Forward>("server", ())?;
    let delay = Duration::from_millis(5);
    app.connections([
        connect(&client.ports.output, &server.ports.input),
        connect(&server.ports.output, &client.ports.input).after(delay),
    ])?;
    let reply = app.record_delivery(&client.ports.input)?;
    let request = app.record_publication(&client.ports.output)?;
    let app = app.finish()?;
    let boundary = app.boundary([client.id()])?;
    let reference = app
        .deployment()
        .record(
            Recording::persistent()
                .capture_boundary(&boundary)?
                .finish(),
        )
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    let experiment = || {
        Replay::from(&reference)
            .boundary(&boundary)
            .feedback(FeedbackPolicy::Validated)
            .compare(&request)
    };
    let changed = || -> Result<_> {
        app.deployment()
            .bind::<Request>(&client, Some(2))?
            .replay(experiment())?
            .record(Recording::in_memory().capture(&reply))
            .compile()?
            .run_logical(None)
    };
    // Keep both dispatchers registered. Parallel tests can first reach the same callsites.
    #[cfg(feature = "hosted-tracing")]
    let _disabled = tracing::subscriber::set_default(tracing::subscriber::NoSubscriber::default());
    let run = changed()?;
    let report = run.replay_report().unwrap();
    #[cfg(feature = "hosted-tracing")]
    {
        use std::io::{Read, Seek};
        let mut file = tempfile::tempfile()?;
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter("boomerang::replay=trace")
            .with_ansi(false)
            .without_time()
            .with_writer(file.try_clone()?)
            .finish();
        let _enabled = tracing::subscriber::set_default(subscriber);
        let traced = changed()?;
        let evidence = traced.replay_report().unwrap();
        assert_eq!(evidence.stop, report.stop);
        assert_eq!(evidence.last_completed, report.last_completed);
        assert_eq!(
            evidence.difference(&request).unwrap().values::<u32>()?,
            report.difference(&request).unwrap().values::<u32>()?
        );
        assert_eq!(
            evidence.validity(reply.point().port(), Tag::new(delay, 0)),
            report.validity(reply.point().port(), Tag::new(delay, 0))
        );
        assert_eq!(
            traced.into_recording()?.events(&reply)?,
            reference.events(&reply)?
        );
        let rejected = app
            .deployment()
            .replay(experiment())?
            .compile()?
            .run(RunOptions::default())
            .err()
            .unwrap();
        file.rewind()?;
        let mut trace = String::new();
        file.read_to_string(&mut trace)?;

        assert!(trace
            .lines()
            .any(|line| line.contains("attempt=") && line.contains(&rejected.to_string())));
        assert!(trace
            .lines()
            .any(|line| line.contains("DEBUG") && line.contains("Validated")));
        assert!(trace.lines().any(|line| line.contains("TRACE")
            && line.contains("client/output")
            && line.contains("occurrence=1")));
    }
    assert_eq!(
        report.validity(reply.point().port(), Tag::ZERO),
        Validity::Verified
    );
    assert_eq!(
        report.validity(reply.point().port(), Tag::new(delay, 0)),
        Validity::Unverified
    );
    assert_eq!(
        run.into_recording()?.events(&reply)?,
        reference.events(&reply)?
    );
    let stopped = app
        .deployment()
        .bind::<Request>(&client, Some(2))?
        .replay(experiment().on_difference(OnDifference::Stop))?
        .compile()?
        .run_logical(None)?;
    assert!(stopped.replay_report().unwrap().comparison_stop);
    assert_eq!(stopped.state::<Request>("client").unwrap().received, None);
    let error = app
        .deployment()
        .bind::<Request>(&client, Some(3))?
        .replay(experiment())?
        .compile()?
        .run_logical(None)
        .err()
        .unwrap();
    assert!(format!("{error:#}").contains("rejected reply"));
    let partial = error.downcast_ref::<ReplayReport>().unwrap();
    assert_eq!(partial.stop, Some(ReplayStop::Failure));
    assert_eq!(partial.last_completed, Some(Tag::ZERO));
    assert_eq!(
        partial.difference(&request).unwrap().values::<u32>()?,
        (Some(&1), Some(&3))
    );
    Ok(())
}

#[test]
fn compare_parallel_startup_and_a_retained_delayed_connection() -> Result<()> {
    let mut app = ApplicationBuilder::new("parallel")?;
    let source = app.component::<Request>("source", Some(7))?;
    let relay = app.component::<Forward>("relay", ())?;
    let sink = app.component::<Request>("sink", Some(1))?;
    let delay = Duration::from_millis(4);
    app.connections([
        connect(&source.ports.output, &relay.ports.input),
        connect(&relay.ports.output, &sink.ports.input).after(delay),
    ])?;
    let incoming = app.record_delivery(&relay.ports.input)?;
    let delayed = app.record_delivery(&sink.ports.input)?;
    let independent = app.record_publication(&sink.ports.output)?;
    let app = app.finish()?;
    let boundary = app.boundary([relay.id(), sink.id()])?;
    let reference = app
        .deployment()
        .record(
            Recording::in_memory()
                .capture(&incoming)
                .capture(&delayed)
                .capture(&independent),
        )
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    let run = app
        .deployment()
        .bind::<Request>(&sink, Some(2))?
        .replay(
            Replay::from(&reference)
                .boundary(&boundary)
                .compare(&delayed)
                .compare(&independent),
        )?
        .compile()?
        .run(RunOptions {
            pacing: boomerang::runtime::Pacing::Logical,
            workers: std::num::NonZeroUsize::new(2),
            ..Default::default()
        })?;
    let report = run.replay_report().unwrap();
    assert_eq!(
        report.difference(&independent).unwrap().values::<u32>()?,
        (Some(&1), Some(&2))
    );
    assert!(report.difference(&delayed).is_none());
    assert_eq!(run.state::<Request>("sink").unwrap().received, Some(7));
    Ok(())
}

#[test]
fn reference_wiring_survives_reordering_but_cannot_be_inferred_from_legacy_inputs() -> Result<()> {
    use boomerang_replay::{evidence::Import, RecordingBundle};
    let mut app = ApplicationBuilder::new("feedback")?;
    let client = app.component::<Request>("client", Some(1))?;
    let server = app.component::<Forward>("server", ())?;
    app.connections([
        connect(&client.ports.output, &server.ports.input),
        connect(&server.ports.output, &client.ports.input),
    ])?;
    let reply = app.record_delivery(&client.ports.input)?;
    let request = app.record_publication(&client.ports.output)?;
    let recording = app
        .finish()?
        .deployment()
        .record(
            Recording::persistent()
                .capture(&reply)
                .capture(&request)
                .finish(),
        )
        .compile()?
        .run_logical(None)?
        .into_recording()?;
    let bundle = RecordingBundle::new(0u32, recording);
    for legacy in [false, true] {
        let mut app = ApplicationBuilder::new("feedback")?;
        let client = app.component::<Request>("client", Some(2))?;
        let server = app.component::<Forward>("server", ())?;
        app.connections([connect(&server.ports.output, &client.ports.input)])?;
        if !legacy {
            app.connections([connect(&client.ports.output, &server.ports.input)])?;
        }
        app.record_delivery(&client.ports.input)?;
        app.record_publication(&client.ports.output)?;
        let app = app.finish()?;
        let boundary = app.boundary([client.id()])?;
        let export = bundle.export()?;
        let mut import = Import::<u32>::new(&app, export.manifest())?;
        let (end, graph) = export.write_with_dependencies(|event| import.push(event))?;
        let reference = import.finish_with_dependencies(end, None, graph.filter(|_| !legacy))?;
        let candidate = app
            .deployment()
            .replay(Replay::from(reference.history()).boundary(&boundary))
            .and_then(|deployment| deployment.compile());
        if legacy {
            assert!(candidate
                .unwrap_err()
                .to_string()
                .contains("reference dependencies"));
            app.deployment()
                .include_only([client.id()])?
                .replay_from(reference.history())?
                .compile()?;
        } else {
            let run = candidate?.run_logical(None)?;
            assert!(run.replay_report().unwrap().feedback_stop);
        }
    }
    Ok(())
}

#[cfg(feature = "mcap")]
#[test]
fn indexed_feedback_checks_the_request_before_immediate_and_delayed_replies() -> Result<()> {
    for delay in [Duration::ZERO, Duration::from_millis(5)] {
        let mut app = ApplicationBuilder::new("feedback")?;
        let client = app.component::<Request>("client", Some(1))?;
        let server = app.contract::<Ports>("server")?;
        app.connections([
            connect(&client.ports.output, &server.ports.input),
            connect(&server.ports.output, &client.ports.input).after(delay),
        ])?;
        let reply = app.record_delivery(&client.ports.input)?;
        let request = app.record_publication(&client.ports.output)?;
        let app = app.finish()?;

        use boomerang::{InputMode, InputProfiles};
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("feedback.mcap");
        let profiles = || -> Result<_> {
            let mut inputs = app.inputs::<u32>();
            inputs.delivery(&server, &reply)?;
            let mut profiles = InputProfiles::new("default", inputs);
            profiles.isolated("client", app.boundary([client.id()])?)?;
            Ok(profiles)
        };
        profiles()?
            .prepare(InputMode::Record(path.clone()), None, 1)?
            .compile(app.deployment().bind::<Forward>(&server, ())?)?
            .run_logical(None)?;
        for actual in [Some(1), Some(2), None] {
            let run = profiles()?
                .prepare(InputMode::Replay(path.clone()), Some("client"), 0)?
                .compile(app.deployment().bind::<Request>(&client, actual)?)?
                .run_logical(None)?;
            let report = run.replay_report().unwrap();
            assert_eq!(report.feedback_stop, actual != Some(1));
            assert_eq!(
                run.state::<Request>("client").unwrap().received,
                actual.filter(|v| *v == 1)
            );
            if actual != Some(1) {
                let diagnostic = report.first_difference().unwrap().to_string();
                assert!(diagnostic.contains("expected 01"));
                assert!(diagnostic.contains(if actual.is_some() {
                    "actual 02"
                } else {
                    "actual absent"
                }));
                assert_eq!(
                    report.difference(&request).unwrap().values::<u32>()?,
                    (Some(&1), actual.as_ref())
                );
            }
        }
    }
    Ok(())
}
