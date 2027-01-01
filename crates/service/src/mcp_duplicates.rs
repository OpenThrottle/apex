//! Finding and merging copies of one MCP server that earlier imports left behind (OT plan
//! 01a29ee7): `datadog`, `datadog-2` and `datadog-3`, one per config file.
//!
//! Copies are instances that run the same server (`same_server`), with equal settled fields (env,
//! headers, their `Bearer ` prefixes), equal secret values read from the secret store, and the
//! same allowed tools and repository transports. A merge keeps the instance with the shortest
//! name (the oldest on a tie), turns it on wherever any copy was on, and removes the rest. Nothing
//! merges by itself: the user asks.

use ot_api::domain::{
    McpField, McpInstance, McpName, McpTransport, McpValue, RepositoryId, same_server, secret_ref,
};
use ot_api::{McpCopy, McpDifferingSet, McpDuplicateSet, McpDuplicates, RpcResult};
use ot_store::{McpEnablements, McpMerge};

use crate::Service;
use crate::mcp::secret_error;
use crate::rpc::store_error;

/// What makes two instances copies, besides running the same server.
struct Settled {
    /// Env vars or headers, a secret reduced to its prefix.
    fields: Vec<(McpField, Option<String>, Option<String>)>,
    /// The saved value of each secret field, a 1Password reference as the reference.
    secrets: Vec<(McpField, Option<String>)>,
    allowed_tools: Vec<String>,
    /// Repository transports, as saved, by repository.
    repository_transports: Vec<(RepositoryId, McpTransport)>,
    preset_key: Option<String>,
    /// An OAuth sign-in is never merged away: its tokens are not compared.
    oauth: bool,
}

fn fields_of(transport: &McpTransport) -> Vec<(McpField, Option<String>, Option<String>)> {
    transport
        .fields()
        .into_iter()
        .map(|(field, value)| match value {
            McpValue::Plain { value } => (field, Some(value.clone()), None),
            McpValue::Secret { prefix, .. } => (field, None, prefix.clone()),
        })
        .collect()
}

fn without_hints(transport: &McpTransport) -> McpTransport {
    let mut transport = transport.clone();
    let fields: Vec<McpField> = transport.fields().into_iter().map(|(f, _)| f).collect();
    for field in fields {
        if let Some(McpValue::Secret { hint, .. }) = transport.field_mut(&field) {
            *hint = None;
        }
    }
    transport
}

/// The aspects that differ between two instances, empty when they are copies.
fn differences(a: &Settled, b: &Settled) -> Vec<&'static str> {
    let mut out = Vec::new();
    if a.oauth || b.oauth {
        out.push("sign-in");
    }
    if a.fields != b.fields {
        out.push("env or headers");
    }
    if a.secrets != b.secrets {
        out.push("secrets");
    }
    if a.allowed_tools != b.allowed_tools || a.preset_key != b.preset_key {
        out.push("allowed tools");
    }
    if a.repository_transports != b.repository_transports {
        out.push("repository settings");
    }
    out
}

fn copy(instance: &McpInstance, enablements: &McpEnablements) -> McpCopy {
    McpCopy {
        id: instance.id,
        name: instance.name.clone(),
        enabled_for: enablements
            .overrides
            .iter()
            .filter(|o| o.enabled)
            .map(|o| o.repository_id)
            .collect(),
        enabled_globally: enablements.global,
    }
}

impl Service {
    fn settled(&self, instance: &McpInstance, enablements: &McpEnablements) -> RpcResult<Settled> {
        let mut secrets = Vec::new();
        for (field, value) in instance.transport.fields() {
            if value.is_secret() {
                let secret_ref = secret_ref(instance.id, &field);
                let saved = ot_agents::secrets::saved(self.mcp.secrets.as_ref(), &secret_ref)
                    .map_err(secret_error)?
                    .map(|value| value.expose().to_owned());
                secrets.push((field, saved));
            }
        }
        let mut allowed_tools = instance.allowed_tools.clone();
        allowed_tools.sort();
        let mut repository_transports: Vec<_> = enablements
            .transports
            .iter()
            .map(|t| (t.repository_id, without_hints(&t.transport)))
            .collect();
        repository_transports.sort_by_key(|(id, _)| *id);
        Ok(Settled {
            fields: fields_of(&instance.transport),
            secrets,
            allowed_tools,
            repository_transports,
            preset_key: instance.preset_key.clone(),
            oauth: instance.auth.oauth().is_some(),
        })
    }

    /// Every set of copies, and every group of instances that run one server but differ.
    async fn find_duplicates(&self) -> RpcResult<McpDuplicates> {
        let listed = self.store.list_mcp_instances().await.map_err(store_error)?;
        let candidates: Vec<&(McpInstance, McpEnablements)> =
            listed.iter().filter(|(i, _)| !i.builtin).collect();
        // Instances that run one server, in the order listed.
        let mut clusters: Vec<Vec<&(McpInstance, McpEnablements)>> = Vec::new();
        for entry in candidates {
            match clusters
                .iter_mut()
                .find(|cluster| same_server(&cluster[0].0.transport, &entry.0.transport))
            {
                Some(cluster) => cluster.push(entry),
                None => clusters.push(vec![entry]),
            }
        }
        let mut found = McpDuplicates::default();
        for cluster in clusters.into_iter().filter(|cluster| cluster.len() > 1) {
            let mut partitions: Vec<(Settled, Vec<&(McpInstance, McpEnablements)>)> = Vec::new();
            for entry in cluster.iter().copied() {
                let settled = self.settled(&entry.0, &entry.1)?;
                match partitions
                    .iter_mut()
                    .find(|(rep, _)| differences(rep, &settled).is_empty())
                {
                    Some((_, members)) => members.push(entry),
                    None => partitions.push((settled, vec![entry])),
                }
            }
            if partitions.len() > 1 {
                let mut differs_in: Vec<String> = Vec::new();
                for (other, _) in &partitions[1..] {
                    for why in differences(&partitions[0].0, other) {
                        if !differs_in.iter().any(|seen| seen == why) {
                            differs_in.push(why.to_owned());
                        }
                    }
                }
                let mut names: Vec<McpName> = cluster.iter().map(|(i, _)| i.name.clone()).collect();
                names.sort();
                found.differing.push(McpDifferingSet { names, differs_in });
            }
            for (_, mut members) in partitions {
                if members.len() < 2 {
                    continue;
                }
                members.sort_by(|a, b| {
                    (a.0.name.as_str().len(), a.0.created_at, &a.0.name).cmp(&(
                        b.0.name.as_str().len(),
                        b.0.created_at,
                        &b.0.name,
                    ))
                });
                let kept = copy(&members[0].0, &members[0].1);
                let removed = members[1..].iter().map(|(i, e)| copy(i, e)).collect();
                found.sets.push(McpDuplicateSet { kept, removed });
            }
        }
        found.sets.sort_by(|a, b| a.kept.name.cmp(&b.kept.name));
        found.differing.sort_by(|a, b| a.names.cmp(&b.names));
        Ok(found)
    }

    pub(crate) async fn mcp_find_duplicates(&self) -> RpcResult<McpDuplicates> {
        self.local_only("look for duplicate MCP servers")?;
        self.find_duplicates().await
    }

    pub(crate) async fn mcp_merge_duplicates(&self) -> RpcResult<McpDuplicates> {
        self.local_only("merge duplicate MCP servers")?;
        let found = self.find_duplicates().await?;
        if found.sets.is_empty() {
            return Ok(found);
        }
        let merges: Vec<McpMerge> = found
            .sets
            .iter()
            .map(|set| McpMerge {
                keep: set.kept.id,
                remove: set.removed.iter().map(|copy| copy.id).collect(),
            })
            .collect();
        let removed = self
            .store
            .merge_mcp_copies(&merges)
            .await
            .map_err(store_error)?;
        // Only now that the rows are gone: a secret outlives a failed merge, never the reverse.
        for instance in &removed {
            for (field, value) in instance.transport.fields() {
                if value.is_secret()
                    && let Err(err) = self.mcp.secrets.delete(&secret_ref(instance.id, &field))
                {
                    tracing::warn!(%err, server = %instance.name, %field, "could not delete a merged MCP secret");
                }
            }
        }
        tracing::info!(
            sets = found.sets.len(),
            removed = removed.len(),
            "merged duplicate MCP servers"
        );
        Ok(found)
    }
}
