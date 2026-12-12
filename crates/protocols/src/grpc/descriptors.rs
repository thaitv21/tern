//! [`GrpcSchema`]: a descriptor pool built from `.proto` files or server reflection.

use std::path::{Path, PathBuf};

use prost_reflect::{DescriptorPool, MethodDescriptor, ServiceDescriptor};

use crate::error::{ErrorKind, ProtocolError};

/// Services, methods and message types known for a gRPC target.
#[derive(Clone)]
pub struct GrpcSchema {
    pool: DescriptorPool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodInfo {
    pub name: String,
    /// Request path, e.g. `/pkg.Service/Method`.
    pub full_name: String,
    /// Fully qualified input message type.
    pub input_type: String,
    /// Fully qualified output message type.
    pub output_type: String,
    pub client_streaming: bool,
    pub server_streaming: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInfo {
    /// Fully qualified service name.
    pub name: String,
    pub methods: Vec<MethodInfo>,
}

impl std::fmt::Debug for GrpcSchema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrpcSchema").field("services", &self.services()).finish()
    }
}

impl GrpcSchema {
    pub(crate) fn from_pool(pool: DescriptorPool) -> Self {
        Self { pool }
    }

    /// Compile `.proto` files at runtime. Each file's parent directory is always an import path
    /// (after the explicit `import_paths`); `google/protobuf/*` imports are built in.
    pub fn from_files(files: &[String], import_paths: &[String]) -> Result<GrpcSchema, ProtocolError> {
        if files.is_empty() {
            return Err(ProtocolError::new(ErrorKind::Other, "no .proto files selected"));
        }
        let mut includes: Vec<PathBuf> =
            import_paths.iter().filter(|p| !p.trim().is_empty()).map(PathBuf::from).collect();
        for file in files {
            let parent = Path::new(file).parent().map(Path::to_path_buf).unwrap_or_default();
            let parent = if parent.as_os_str().is_empty() { PathBuf::from(".") } else { parent };
            if !includes.contains(&parent) {
                includes.push(parent);
            }
        }
        let proto_err = |e: protox::Error| ProtocolError::new(ErrorKind::Protocol, format!("proto compile error: {e}"));
        let mut compiler = protox::Compiler::new(&includes).map_err(proto_err)?;
        compiler.include_imports(true);
        compiler.open_files(files).map_err(proto_err)?;
        Ok(Self { pool: compiler.descriptor_pool() })
    }

    /// All services in the schema, excluding the server reflection services.
    pub fn services(&self) -> Vec<ServiceInfo> {
        self.pool
            .services()
            .filter(|s| !is_reflection_service(s.full_name()))
            .map(|s| ServiceInfo { name: s.full_name().to_string(), methods: s.methods().map(method_info).collect() })
            .collect()
    }

    /// Look up a method; `service` may be fully qualified or an unambiguous short name.
    pub fn method(&self, service: &str, method: &str) -> Option<MethodInfo> {
        self.method_descriptor(service, method).map(method_info)
    }

    /// Pretty JSON skeleton for a message type (fully qualified, leading `.` allowed).
    /// Unknown types yield `{}`.
    pub fn example_json(&self, message_type: &str) -> String {
        let value = match self.pool.get_message_by_name(message_type.trim_start_matches('.')) {
            Some(desc) => super::example::message_skeleton(&desc),
            None => serde_json::Value::Object(Default::default()),
        };
        serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".into())
    }

    pub(crate) fn method_descriptor(&self, service: &str, method: &str) -> Option<MethodDescriptor> {
        self.service_descriptor(service)?.methods().find(|m| m.name() == method)
    }

    fn service_descriptor(&self, service: &str) -> Option<ServiceDescriptor> {
        let service = service.trim().trim_start_matches('.');
        if let Some(s) = self.pool.get_service_by_name(service) {
            return Some(s);
        }
        let mut matches = self.pool.services().filter(|s| s.name() == service);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

pub(crate) fn is_reflection_service(name: &str) -> bool {
    name.starts_with("grpc.reflection.")
}

fn method_info(m: MethodDescriptor) -> MethodInfo {
    MethodInfo {
        name: m.name().to_string(),
        full_name: request_path(&m),
        input_type: m.input().full_name().to_string(),
        output_type: m.output().full_name().to_string(),
        client_streaming: m.is_client_streaming(),
        server_streaming: m.is_server_streaming(),
    }
}

pub(crate) fn request_path(m: &MethodDescriptor) -> String {
    format!("/{}/{}", m.parent_service().full_name(), m.name())
}
