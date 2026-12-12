//! Descriptor discovery through gRPC server reflection (v1, falling back to v1alpha).

use std::collections::{HashMap, HashSet, VecDeque};

use prost_reflect::DescriptorPool;
use prost_reflect::prost::Message as _;
use prost_reflect::prost_types::FileDescriptorProto;
use tokio::sync::mpsc;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::codec::Streaming;
use tonic::transport::Channel;
use tonic::{Code, Status};
use tonic_reflection::pb::v1::server_reflection_request::MessageRequest;
use tonic_reflection::pb::v1::server_reflection_response::MessageResponse;
use tonic_reflection::pb::v1::{ServerReflectionRequest, ServerReflectionResponse};

use super::descriptors::is_reflection_service;
use super::{Failure, apply_metadata};
use crate::error::{ErrorKind, ProtocolError};

// v1 and v1alpha messages are wire-identical, so the v1 types serve both paths.
const V1_PATH: &str = "/grpc.reflection.v1.ServerReflection/ServerReflectionInfo";
const V1ALPHA_PATH: &str = "/grpc.reflection.v1alpha.ServerReflection/ServerReflectionInfo";

pub(crate) async fn fetch_pool(
    channel: Channel,
    metadata: &[(String, String)],
) -> Result<DescriptorPool, ProtocolError> {
    match fetch_with(channel.clone(), metadata, V1_PATH).await {
        Err(Failure::Status(s)) if s.code() == Code::Unimplemented => {
            fetch_with(channel, metadata, V1ALPHA_PATH).await.map_err(|f| match f {
                Failure::Status(s) if s.code() == Code::Unimplemented => ProtocolError::new(
                    ErrorKind::Protocol,
                    "server reflection is not supported by this server; import .proto files instead",
                ),
                other => other.into_error("server reflection failed"),
            })
        }
        other => other.map_err(|f| f.into_error("server reflection failed")),
    }
}

struct ReflectionStream {
    tx: mpsc::UnboundedSender<ServerReflectionRequest>,
    rx: Streaming<ServerReflectionResponse>,
}

impl ReflectionStream {
    async fn open(
        channel: Channel,
        metadata: &[(String, String)],
        path: &'static str,
        first: MessageRequest,
    ) -> Result<Self, Failure> {
        let mut grpc = tonic::client::Grpc::new(channel);
        grpc.ready().await.map_err(|e| Failure::Transport(super::transport_error(&e)))?;
        let (tx, rx) = mpsc::unbounded_channel();
        // Queue the first request before awaiting headers: some servers only answer once a
        // request has been received.
        let _ = tx.send(request(first));
        let mut req = tonic::Request::new(UnboundedReceiverStream::new(rx));
        apply_metadata(req.metadata_mut(), metadata).map_err(Failure::Transport)?;
        let codec = tonic_prost::ProstCodec::<ServerReflectionRequest, ServerReflectionResponse>::default();
        let resp = grpc
            .streaming(req, ::http::uri::PathAndQuery::from_static(path), codec)
            .await
            .map_err(Failure::from_status)?;
        Ok(Self { tx, rx: resp.into_inner() })
    }

    /// Response to the request already sent.
    async fn recv(&mut self) -> Result<MessageResponse, Failure> {
        match self.rx.message().await.map_err(Failure::from_status)? {
            Some(resp) => {
                resp.message_response.ok_or_else(|| Failure::Status(Status::internal("empty reflection response")))
            }
            None => Err(Failure::Status(Status::internal("reflection stream ended unexpectedly"))),
        }
    }

    async fn ask(&mut self, req: MessageRequest) -> Result<MessageResponse, Failure> {
        self.tx.send(request(req)).map_err(|_| Failure::Status(Status::internal("reflection stream closed")))?;
        self.recv().await
    }
}

fn request(req: MessageRequest) -> ServerReflectionRequest {
    ServerReflectionRequest { host: String::new(), message_request: Some(req) }
}

async fn fetch_with(
    channel: Channel,
    metadata: &[(String, String)],
    path: &'static str,
) -> Result<DescriptorPool, Failure> {
    let mut stream =
        ReflectionStream::open(channel, metadata, path, MessageRequest::ListServices(String::new())).await?;
    let services: Vec<String> = match stream.recv().await? {
        MessageResponse::ListServicesResponse(list) => {
            list.service.into_iter().map(|s| s.name).filter(|n| !is_reflection_service(n)).collect()
        }
        MessageResponse::ErrorResponse(e) => return Err(error_response(e)),
        _ => return Err(Failure::Status(Status::internal("unexpected reflection response to list_services"))),
    };

    let mut files: HashMap<String, FileDescriptorProto> = HashMap::new();
    let mut requested: HashSet<String> = HashSet::new();
    let mut pending: VecDeque<String> = VecDeque::new();
    let mut last_error: Option<String> = None;

    for service in &services {
        match stream.ask(MessageRequest::FileContainingSymbol(service.clone())).await? {
            MessageResponse::FileDescriptorResponse(r) => {
                add_files(r.file_descriptor_proto, &mut files, &mut requested, &mut pending)?
            }
            MessageResponse::ErrorResponse(e) => {
                last_error = Some(format!("{service}: {}", e.error_message));
            }
            _ => return Err(Failure::Status(Status::internal("unexpected reflection response"))),
        }
        // Resolve dependencies the server did not send along.
        while let Some(name) = pending.pop_front() {
            if files.contains_key(&name) {
                continue;
            }
            match stream.ask(MessageRequest::FileByFilename(name.clone())).await? {
                MessageResponse::FileDescriptorResponse(r) => {
                    add_files(r.file_descriptor_proto, &mut files, &mut requested, &mut pending)?
                }
                MessageResponse::ErrorResponse(e) => match builtin_file(&name) {
                    Some(protos) => {
                        for fd in protos {
                            files.entry(fd.name().to_string()).or_insert(fd);
                        }
                    }
                    None => {
                        return Err(Failure::Transport(ProtocolError::new(
                            ErrorKind::Protocol,
                            format!("server reflection could not provide `{name}`: {}", e.error_message),
                        )));
                    }
                },
                _ => return Err(Failure::Status(Status::internal("unexpected reflection response"))),
            }
        }
    }
    drop(stream);

    if files.is_empty() && !services.is_empty() {
        return Err(Failure::Transport(ProtocolError::new(
            ErrorKind::Protocol,
            format!("server reflection returned no descriptors ({})", last_error.unwrap_or_default()),
        )));
    }
    let mut pool = DescriptorPool::new();
    pool.add_file_descriptor_protos(files.into_values()).map_err(|e| {
        Failure::Transport(ProtocolError::new(ErrorKind::Protocol, format!("invalid descriptors from server: {e}")))
    })?;
    Ok(pool)
}

fn add_files(
    raw: Vec<Vec<u8>>,
    files: &mut HashMap<String, FileDescriptorProto>,
    requested: &mut HashSet<String>,
    pending: &mut VecDeque<String>,
) -> Result<(), Failure> {
    for bytes in raw {
        let fd = FileDescriptorProto::decode(bytes.as_slice()).map_err(|e| {
            Failure::Transport(ProtocolError::new(ErrorKind::Protocol, format!("invalid file descriptor: {e}")))
        })?;
        requested.insert(fd.name().to_string());
        for dep in &fd.dependency {
            if !files.contains_key(dep) && requested.insert(dep.clone()) {
                pending.push_back(dep.clone());
            }
        }
        files.entry(fd.name().to_string()).or_insert(fd);
    }
    Ok(())
}

/// `google/protobuf/*` files compiled from protox's bundled copies, for servers that do not
/// expose well-known types over reflection.
fn builtin_file(name: &str) -> Option<Vec<FileDescriptorProto>> {
    if !name.starts_with("google/protobuf/") {
        return None;
    }
    let mut compiler = protox::Compiler::new(Vec::<std::path::PathBuf>::new()).ok()?;
    compiler.include_imports(true);
    compiler.open_file(name).ok()?;
    Some(compiler.file_descriptor_set().file)
}

fn error_response(e: tonic_reflection::pb::v1::ErrorResponse) -> Failure {
    Failure::Status(Status::new(Code::from_i32(e.error_code), e.error_message))
}
