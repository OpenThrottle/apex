//! The trace span of every JSON-RPC call (OT plan 01a2d21b): one middleware on every connection.
//! A span names the method, the kind of caller, the outcome and an error code, never a parameter or
//! a result. A subscription's span ends when it is accepted or refused, not when it closes.

use std::future::Future;

use jsonrpsee::core::middleware::{Batch, BatchEntry, Notification, Request};
use jsonrpsee::core::server::BatchResponseBuilder;
use jsonrpsee::server::middleware::rpc::{RpcServiceBuilder, RpcServiceT};
use jsonrpsee::{MethodResponse, Methods};
use ot_trace::Ending;
use tower::layer::util::{Identity, Stack};
use tracing::Instrument as _;
use tracing::field::Empty;

use crate::Caller;

/// What [`middleware`] builds.
pub(crate) type Traced<L> = RpcServiceBuilder<Stack<L, Identity>>;

/// The middleware for a connection of `caller`, which may call `methods`.
pub(crate) fn middleware<S>(
    methods: &Methods,
    caller: Caller,
) -> Traced<tower::layer::LayerFn<impl Fn(S) -> Trace<S> + Clone + use<S>>> {
    let methods = methods.clone();
    let caller = match caller {
        Caller::Local => "local",
        Caller::Agent { .. } => "agent",
        Caller::Device(_) => "device",
        Caller::Anonymous => "pair",
    };
    RpcServiceBuilder::new().layer_fn(move |service| Trace {
        service,
        methods: methods.clone(),
        caller,
    })
}

#[derive(Clone)]
pub(crate) struct Trace<S> {
    service: S,
    methods: Methods,
    caller: &'static str,
}

impl<S> RpcServiceT for Trace<S>
where
    S: RpcServiceT<
            MethodResponse = MethodResponse,
            NotificationResponse = MethodResponse,
            BatchResponse = MethodResponse,
        > + Clone
        + Send
        + Sync
        + 'static,
{
    type MethodResponse = MethodResponse;
    type NotificationResponse = MethodResponse;
    type BatchResponse = MethodResponse;

    fn call<'a>(&self, request: Request<'a>) -> impl Future<Output = MethodResponse> + Send + 'a {
        let span = tracing::info_span!(
            "rpc",
            rpc.method = Empty,
            rpc.caller = self.caller,
            outcome = Empty,
            error_code = Empty,
        );
        // Only a registered method's name: a client can send any text as one.
        if let Some((name, _)) = self.methods.method_with_name(request.method_name()) {
            span.record("rpc.method", name);
        }
        let ending = Ending::new(span);
        let service = self.service.clone();
        async move {
            let response = service
                .call(request)
                .instrument(ending.span().clone())
                .await;
            match response.as_error_code() {
                None => ending.ok(),
                Some(code) => ending.error(&code.to_string()),
            }
            response
        }
    }

    /// As the server's own batch, with each call going through [`Self::call`].
    fn batch<'a>(&self, batch: Batch<'a>) -> impl Future<Output = MethodResponse> + Send + 'a {
        let this = self.clone();
        async move {
            let mut responses =
                BatchResponseBuilder::new_with_limit(ot_api::MAX_RPC_MESSAGE_BYTES as usize);
            let mut notified = false;
            for entry in batch {
                let response = match entry {
                    Ok(BatchEntry::Call(request)) => this.call(request).await,
                    Ok(BatchEntry::Notification(notification)) => {
                        notified = true;
                        this.notification(notification).await;
                        continue;
                    }
                    Err(err) => {
                        let (err, id) = err.into_parts();
                        MethodResponse::error(id, err)
                    }
                };
                if let Err(too_large) = responses.append(response) {
                    return too_large;
                }
            }
            if responses.is_empty() && notified {
                MethodResponse::notification()
            } else {
                MethodResponse::from_batch(responses.finish())
            }
        }
    }

    fn notification<'a>(
        &self,
        notification: Notification<'a>,
    ) -> impl Future<Output = MethodResponse> + Send + 'a {
        self.service.notification(notification)
    }
}
