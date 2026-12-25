//! `ops gcp egress`: the Firm's fixed egress and the Cloud Armor policy that
//! admits only it.
//!
//! One custom-mode VPC in the egress project holds, per site, a subnet, a
//! reserved Premium-tier address, and a Debian VM that installs Tailscale and
//! forwards for the tailnet. Each site has a reserved IPv4 and IPv6 address.
//! A Firm admin enrolls each VM over IAP; nothing here carries an enrollment
//! credential, and [`advertised`] states the Tailscale settings each VM
//! advertises. Each application project then gets a global Cloud Armor
//! policy that allows the reserved IPv4 addresses of every site that is not
//! exit-only and denies every other source. `ops ship` attaches that policy when the row
//! names it in `NAVIGATOR_APP_ARMOR_POLICY`. Each named GKE cluster's control
//! plane admits the same addresses and nothing else, so `kubectl`, and with it
//! any database session, starts from the tailnet.
//!
//! Every resource is read first. A missing one is created in
//! [`Mode::Apply`] and reported in [`Mode::Check`]. An existing VM, subnet,
//! or address is reused as it stands; only the policy's allow rule and the
//! control planes' authorized networks are converged, because their source
//! lists follow the addresses.

use serde_json::{json, Value};

use super::access::Mode;
use super::client::{GcpClient, GcpService, HttpResponse};
use super::error::{SetupError, SetupResult};
use super::lro;

/// The egress VPC, its firewall rules' prefix, and the VMs' network tag.
pub const NETWORK: &str = "firm-egress";
/// The allow rule's priority in the application policy.
const ALLOW_PRIORITY: u32 = 1000;
/// IAP's TCP-forwarding source range, for SSH to the VMs.
const IAP_RANGE: &str = "35.235.240.0/20";
/// Tailscale's direct `WireGuard` port.
const WIREGUARD_PORT: &str = "41641";
const STARTUP_SCRIPT: &str = include_str!("egress-startup.sh");
/// The tag every egress VM carries; the tailnet policy auto-approves its exit
/// node.
pub const EGRESS_TAG: &str = "tag:egress";
/// The tag an application site's VM adds for its app connector routes.
pub const CONNECTOR_TAG: &str = "tag:connector";
const EXIT_ROUTES: [&str; 2] = ["0.0.0.0/0", "::/0"];

/// One egress site: a city name, the zone its VM runs in, the machine type,
/// the subnet range, and whether it is only a tailnet exit node. An
/// exit-only site stays out of the Cloud Armor allowlist and advertises no
/// application routes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub name: String,
    pub zone: String,
    pub machine_type: String,
    pub cidr: String,
    pub exit_only: bool,
}

impl Site {
    fn region(&self) -> &str {
        self.zone
            .rsplit_once('-')
            .map_or(&self.zone, |(region, _)| region)
    }
    fn resource(&self) -> String {
        format!("{NETWORK}-{}", self.name)
    }
    fn address(&self) -> String {
        format!("{NETWORK}-{}-ip", self.name)
    }
    fn address6(&self) -> String {
        format!("{NETWORK}-{}-ipv6", self.name)
    }
    /// The VM's name, which is also its Tailscale hostname.
    #[must_use]
    pub fn vm(&self) -> String {
        self.resource()
    }
}

/// Parse `NAVIGATOR_EGRESS_SITES`: comma-separated
/// `name=zone:machine-type:cidr[:exit]` entries.
pub fn parse_sites(text: &str) -> anyhow::Result<Vec<Site>> {
    let invalid = |entry: &str| {
        anyhow::anyhow!("egress site `{entry}` must be name=zone:machine-type:cidr[:exit]")
    };
    let lower = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let sites = text
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let (name, rest) = entry.split_once('=').ok_or_else(|| invalid(entry))?;
            let mut parts = rest.split(':');
            let (Some(zone), Some(machine_type), Some(cidr), role, None) = (
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
                parts.next(),
            ) else {
                return Err(invalid(entry));
            };
            let exit_only = match role {
                None => false,
                Some("exit") => true,
                Some(_) => return Err(invalid(entry)),
            };
            let site = Site {
                name: name.into(),
                zone: zone.into(),
                machine_type: machine_type.into(),
                cidr: cidr.into(),
                exit_only,
            };
            let cidr_ok = cidr.split_once('/').is_some_and(|(ip, len)| {
                ip.parse::<std::net::Ipv4Addr>().is_ok() && len.parse::<u8>().is_ok_and(|n| n <= 32)
            });
            if lower(name) && lower(zone) && zone.contains('-') && lower(machine_type) && cidr_ok {
                Ok(site)
            } else {
                Err(invalid(entry))
            }
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    anyhow::ensure!(!sites.is_empty(), "NAVIGATOR_EGRESS_SITES names no site");
    Ok(sites)
}

/// One GKE cluster whose control plane admits only the egress addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlPlane {
    project: String,
    location: String,
    cluster: String,
}

/// Parse `NAVIGATOR_EGRESS_CONTROL_PLANES`: comma-separated
/// `project/location/cluster` entries.
pub fn parse_control_planes(text: &str) -> anyhow::Result<Vec<ControlPlane>> {
    text.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(|entry| match entry.split('/').collect::<Vec<_>>()[..] {
            [project, location, cluster] if ![project, location, cluster].contains(&"") => {
                Ok(ControlPlane {
                    project: project.into(),
                    location: location.into(),
                    cluster: cluster.into(),
                })
            }
            _ => anyhow::bail!("control plane `{entry}` must be project/location/cluster"),
        })
        .collect()
}

/// Converge the egress project, each application project's policy, and each
/// control plane's authorized networks.
/// Returns one line per change made or needed; empty means converged.
pub async fn reconcile(
    client: &GcpClient,
    project_id: &str,
    sites: &[Site],
    armor: &[(String, String)],
    control_planes: &[ControlPlane],
    mode: Mode,
) -> SetupResult<Vec<String>> {
    let mut drift = Vec::new();
    let global = format!("/compute/v1/projects/{project_id}/global");
    ensure(
        client,
        &format!("{global}/networks"),
        NETWORK,
        &format!("{global}/operations/{{name}}"),
        json!({"name": NETWORK, "autoCreateSubnetworks": false,
               "routingConfig": {"routingMode": "REGIONAL"}}),
        mode,
        &mut drift,
    )
    .await?;
    for (rule, source, protocol, port) in [
        ("iap-ssh", IAP_RANGE, "tcp", "22"),
        ("wireguard", "0.0.0.0/0", "udp", WIREGUARD_PORT),
    ] {
        let name = format!("{NETWORK}-{rule}");
        ensure(
            client,
            &format!("{global}/firewalls"),
            &name,
            &format!("{global}/operations/{{name}}"),
            json!({"name": name, "network": format!("projects/{project_id}/global/networks/{NETWORK}"),
                   "direction": "INGRESS", "allowed": [{"IPProtocol": protocol, "ports": [port]}],
                   "sourceRanges": [source], "targetTags": [NETWORK],
                   "logConfig": {"enable": true, "metadata": "EXCLUDE_ALL_METADATA"}}),
            mode,
            &mut drift,
        )
        .await?;
    }

    let mut addresses = Vec::new();
    for site in sites {
        let address = provision_site(client, project_id, site, mode, &mut drift).await?;
        if !site.exit_only {
            addresses.push(address);
        }
    }

    // A site whose address does not exist yet (check mode) has no IP to
    // allow; the policy is converged on the run that creates it.
    let ranges: Option<Vec<String>> = addresses
        .into_iter()
        .map(|address| address.map(|ip| format!("{ip}/32")))
        .collect();
    if let Some(ranges) = ranges {
        for (app_project, policy) in armor {
            converge_policy(client, app_project, policy, &ranges, mode, &mut drift).await?;
        }
        for control_plane in control_planes {
            converge_control_plane(client, control_plane, &ranges, mode, &mut drift).await?;
        }
    } else if !armor.is_empty() || !control_planes.is_empty() {
        drift.push(
            "converge the Cloud Armor policies and control planes once every site address exists"
                .into(),
        );
    }
    Ok(drift)
}

/// Ensure one site's subnet, addresses, and VM. Returns its reserved IPv4
/// address, `None` when check mode left it missing.
async fn provision_site(
    client: &GcpClient,
    project_id: &str,
    site: &Site,
    mode: Mode,
    drift: &mut Vec<String>,
) -> SetupResult<Option<String>> {
    let regional = format!(
        "/compute/v1/projects/{project_id}/regions/{}",
        site.region()
    );
    let operations = format!("{regional}/operations/{{name}}");
    ensure(
        client,
        &format!("{regional}/subnetworks"),
        &site.resource(),
        &operations,
        json!({"name": site.resource(), "ipCidrRange": site.cidr, "region": site.region(),
               "network": format!("projects/{project_id}/global/networks/{NETWORK}"),
               "stackType": "IPV4_IPV6", "ipv6AccessType": "EXTERNAL"}),
        mode,
        drift,
    )
    .await?;
    let address = ensure(
        client,
        &format!("{regional}/addresses"),
        &site.address(),
        &operations,
        json!({"name": site.address(), "networkTier": "PREMIUM"}),
        mode,
        drift,
    )
    .await?
    .and_then(|resource| resource["address"].as_str().map(str::to_owned));
    let address6 = ensure(
        client,
        &format!("{regional}/addresses"),
        &site.address6(),
        &operations,
        json!({"name": site.address6(), "networkTier": "PREMIUM", "ipVersion": "IPV6",
               "ipv6EndpointType": "VM",
               "subnetwork": format!("projects/{project_id}/regions/{}/subnetworks/{}",
                                     site.region(), site.resource())}),
        mode,
        drift,
    )
    .await?
    .and_then(|resource| resource["address"].as_str().map(str::to_owned));
    let zonal = format!("/compute/v1/projects/{project_id}/zones/{}", site.zone);
    ensure(
        client,
        &format!("{zonal}/instances"),
        &site.resource(),
        &format!("{zonal}/operations/{{name}}"),
        instance(project_id, site, address.as_deref(), address6.as_deref()),
        mode,
        drift,
    )
    .await?;
    Ok(address)
}

fn instance(project_id: &str, site: &Site, address: Option<&str>, address6: Option<&str>) -> Value {
    let zone = &site.zone;
    json!({
        "name": site.resource(),
        "machineType": format!("zones/{zone}/machineTypes/{}", site.machine_type),
        "canIpForward": true,
        "tags": {"items": [NETWORK]},
        "labels": {"purpose": "tailscale-egress"},
        "metadata": {"items": [
            {"key": "enable-oslogin", "value": "TRUE"},
            {"key": "block-project-ssh-keys", "value": "TRUE"},
            {"key": "startup-script", "value": STARTUP_SCRIPT},
        ]},
        "shieldedInstanceConfig": {"enableSecureBoot": true, "enableVtpm": true,
                                   "enableIntegrityMonitoring": true},
        "disks": [{"boot": true, "autoDelete": true, "initializeParams": {
            "sourceImage": "projects/debian-cloud/global/images/family/debian-12",
            "diskSizeGb": "10",
            "diskType": format!("zones/{zone}/diskTypes/pd-standard"),
        }}],
        "networkInterfaces": [{
            "subnetwork": format!("projects/{project_id}/regions/{}/subnetworks/{}", site.region(), site.resource()),
            "stackType": "IPV4_IPV6",
            "accessConfigs": [{"name": "External NAT", "type": "ONE_TO_ONE_NAT",
                               "natIP": address, "networkTier": "PREMIUM"}],
            "ipv6AccessConfigs": [{"name": "External IPv6", "type": "DIRECT_IPV6",
                                   "externalIpv6": address6, "externalIpv6PrefixLength": 96,
                                   "networkTier": "PREMIUM"}],
        }],
    })
}

/// Read `{collection}/{name}`; when absent, insert `body` (apply) or report
/// it (check). Returns the resource as it now stands, `None` when check mode
/// left it missing.
async fn ensure(
    client: &GcpClient,
    collection: &str,
    name: &str,
    operation_template: &str,
    body: Value,
    mode: Mode,
    drift: &mut Vec<String>,
) -> SetupResult<Option<Value>> {
    let path = format!("{collection}/{name}");
    if let Some(existing) = read(client, &path).await? {
        return Ok(Some(existing));
    }
    let kind = collection.rsplit('/').next().unwrap_or(collection);
    drift.push(format!("create {kind} {name}"));
    if mode == Mode::Check {
        return Ok(None);
    }
    let response = client
        .post_json(GcpService::Compute, collection, &body)
        .await?;
    let status = response.status_u16();
    let text = response.into_text();
    if !(200..=299).contains(&status) && status != 409 {
        return Err(SetupError::BadStatus {
            operation: format!("create {kind} {name}"),
            status,
            body: text,
        });
    }
    if status != 409 {
        let op: Value = serde_json::from_str(&text).map_err(|source| SetupError::Json {
            what: "compute insert response",
            source,
        })?;
        lro::wait(client, GcpService::Compute, &op, operation_template).await?;
    }
    read(client, &path).await
}

async fn read(client: &GcpClient, path: &str) -> SetupResult<Option<Value>> {
    let response = client.get(GcpService::Compute, path).await?;
    match response.status_u16() {
        404 => Ok(None),
        200..=299 => serde_json::from_str(&response.into_text())
            .map(Some)
            .map_err(|source| SetupError::Json {
                what: "compute resource",
                source,
            }),
        status => Err(SetupError::BadStatus {
            operation: format!("read {path}"),
            status,
            body: response.into_text(),
        }),
    }
}

fn allow_rule(ranges: &[String]) -> Value {
    json!({"priority": ALLOW_PRIORITY, "action": "allow", "preview": false,
           "description": "Allow the Firm's fixed egress addresses",
           "match": {"versionedExpr": "SRC_IPS_V1", "config": {"srcIpRanges": ranges}}})
}

async fn converge_policy(
    client: &GcpClient,
    project_id: &str,
    policy: &str,
    ranges: &[String],
    mode: Mode,
    drift: &mut Vec<String>,
) -> SetupResult<()> {
    let global = format!("/compute/v1/projects/{project_id}/global");
    let body = json!({
        "name": policy, "type": "CLOUD_ARMOR",
        "description": "Navigator employee workspace and MCP via the Firm's fixed egress",
        "rules": [allow_rule(ranges),
                  {"priority": 2_147_483_647_u32, "action": "deny(403)", "preview": false,
                   "description": "Deny all other source addresses",
                   "match": {"versionedExpr": "SRC_IPS_V1", "config": {"srcIpRanges": ["*"]}}}],
    });
    let Some(existing) = ensure(
        client,
        &format!("{global}/securityPolicies"),
        policy,
        &format!("{global}/operations/{{name}}"),
        body,
        mode,
        drift,
    )
    .await?
    else {
        return Ok(());
    };
    let mut live: Vec<String> = existing["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|rule| rule["priority"].as_u64() == Some(ALLOW_PRIORITY.into()))
        .and_then(|rule| rule["match"]["config"]["srcIpRanges"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|ip| ip.as_str().map(str::to_owned))
        .collect();
    live.sort();
    let mut want = ranges.to_vec();
    want.sort();
    if live == want {
        return Ok(());
    }
    drift.push(format!(
        "set {policy} in {project_id} to allow {}",
        want.join(", ")
    ));
    if mode == Mode::Check {
        return Ok(());
    }
    let response = client
        .post_json(
            GcpService::Compute,
            &format!("{global}/securityPolicies/{policy}/patchRule?priority={ALLOW_PRIORITY}"),
            &allow_rule(&want),
        )
        .await?;
    let status = response.status_u16();
    let text = response.into_text();
    if !(200..=299).contains(&status) {
        return Err(SetupError::BadStatus {
            operation: format!("patch the allow rule of {policy}"),
            status,
            body: text,
        });
    }
    let op: Value = serde_json::from_str(&text).map_err(|source| SetupError::Json {
        what: "security policy patch response",
        source,
    })?;
    lro::wait(
        client,
        GcpService::Compute,
        &op,
        &format!("{global}/operations/{{name}}"),
    )
    .await?;
    Ok(())
}

/// Limit a cluster's public control-plane endpoint to `ranges`. Google Cloud's
/// own public addresses are refused too: any other customer's VM holds one.
/// The external DNS endpoint has no source allowlist, so an open one is
/// refused rather than left as a way around this gate.
async fn converge_control_plane(
    client: &GcpClient,
    control_plane: &ControlPlane,
    ranges: &[String],
    mode: Mode,
    drift: &mut Vec<String>,
) -> SetupResult<()> {
    let ControlPlane {
        project,
        location,
        cluster,
    } = control_plane;
    let parent = format!("/v1/projects/{project}/locations/{location}");
    let path = format!("{parent}/clusters/{cluster}");
    let live = container_json(
        client.get(GcpService::Container, &path).await?,
        &format!("read cluster {cluster}"),
    )?;
    let endpoints = &live["controlPlaneEndpointsConfig"];
    if endpoints["dnsEndpointConfig"]["allowExternalTraffic"] == true {
        return Err(SetupError::BadStatus {
            operation: format!("gate the control plane of {cluster}"),
            status: 412,
            body: "its DNS endpoint admits external traffic, which no source allowlist covers"
                .into(),
        });
    }
    let networks = &endpoints["ipEndpointsConfig"]["authorizedNetworksConfig"];
    let mut admitted: Vec<&str> = networks["cidrBlocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["cidrBlock"].as_str())
        .collect();
    admitted.sort_unstable();
    let mut want: Vec<&str> = ranges.iter().map(String::as_str).collect();
    want.sort_unstable();
    if networks["enabled"] == true
        && networks["gcpPublicCidrsAccessEnabled"] == false
        && admitted == want
    {
        return Ok(());
    }
    drift.push(format!(
        "set the control plane of {cluster} in {project} to admit only {}",
        want.join(", ")
    ));
    if mode == Mode::Check {
        return Ok(());
    }
    let blocks: Vec<Value> = want
        .iter()
        .map(|range| json!({"displayName": NETWORK, "cidrBlock": range}))
        .collect();
    // The update replaces the whole block, so carry the settings it keeps.
    let mut desired = networks.clone();
    if !desired.is_object() {
        desired = json!({});
    }
    desired["enabled"] = json!(true);
    desired["gcpPublicCidrsAccessEnabled"] = json!(false);
    desired["cidrBlocks"] = json!(blocks);
    let operation = container_json(
        client
            .put_json(
                GcpService::Container,
                &path,
                &json!({"update": {"desiredControlPlaneEndpointsConfig": {
                    "ipEndpointsConfig": {"authorizedNetworksConfig": desired}}}}),
            )
            .await?,
        &format!("gate the control plane of {cluster}"),
    )?;
    lro::wait(
        client,
        GcpService::Container,
        &operation,
        &format!("{parent}/operations/{{name}}"),
    )
    .await?;
    Ok(())
}

fn container_json(response: HttpResponse, operation: &str) -> SetupResult<Value> {
    let status = response.status_u16();
    let body = response.into_text();
    if !(200..=299).contains(&status) {
        return Err(SetupError::BadStatus {
            operation: operation.into(),
            status,
            body,
        });
    }
    serde_json::from_str(&body).map_err(|source| SetupError::Json {
        what: "container response",
        source,
    })
}

/// The Tailscale settings an egress VM advertises.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advertised {
    pub tags: Vec<String>,
    pub routes: Vec<String>,
    pub ssh: bool,
    pub connector: bool,
}

/// Parse `NAVIGATOR_EGRESS_APP_ROUTES`: comma-separated IPv4 or IPv6 CIDRs
/// that every application site advertises alongside its exit node.
pub fn parse_routes(text: &str) -> anyhow::Result<Vec<String>> {
    text.split(',')
        .map(str::trim)
        .filter(|route| !route.is_empty())
        .map(|route| {
            let valid = route.split_once('/').is_some_and(|(ip, len)| {
                let len = len.parse::<u8>().ok();
                match ip.parse::<std::net::IpAddr>() {
                    Ok(std::net::IpAddr::V4(_)) => len.is_some_and(|n| n <= 32),
                    Ok(std::net::IpAddr::V6(_)) => len.is_some_and(|n| n <= 128),
                    Err(_) => false,
                }
            });
            anyhow::ensure!(valid, "egress route `{route}` must be a CIDR");
            Ok(route.to_owned())
        })
        .collect()
}

/// What `site` advertises: every site is a tailnet exit node with Tailscale
/// SSH; an application site also carries the connector tag and the
/// application routes.
#[must_use]
pub fn advertised(site: &Site, app_routes: &[String]) -> Advertised {
    let mut routes: Vec<String> = EXIT_ROUTES.iter().map(|&r| r.to_owned()).collect();
    let mut tags = vec![EGRESS_TAG.to_owned()];
    if !site.exit_only {
        tags.push(CONNECTOR_TAG.to_owned());
        routes.extend(app_routes.iter().cloned());
    }
    tags.sort();
    routes.sort();
    Advertised {
        tags,
        routes,
        ssh: true,
        connector: !site.exit_only,
    }
}

/// The command, run on the VM, whose output [`parse_node`] reads: the node's
/// local settings and its status, whose tags are the ones the tailnet
/// granted, including tags an admin set in the console.
pub const READ_NODE: &str = r#"printf '{"prefs":%s,"status":%s}' "$(sudo tailscale debug prefs)" "$(tailscale status --json)""#;

/// Read [`READ_NODE`]'s output. `None` means the node is not signed in.
pub fn parse_node(json: &str) -> anyhow::Result<Option<Advertised>> {
    let node: Value = serde_json::from_str(json)?;
    let prefs = &node["prefs"];
    if prefs["LoggedOut"].as_bool().unwrap_or(true) {
        return Ok(None);
    }
    let strings = |value: &Value| {
        let mut values: Vec<String> = value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect();
        values.sort();
        values
    };
    Ok(Some(Advertised {
        tags: strings(&node["status"]["Self"]["Tags"]),
        routes: strings(&prefs["AdvertiseRoutes"]),
        ssh: prefs["RunSSH"].as_bool().unwrap_or(false),
        connector: prefs["AppConnector"]["Advertise"]
            .as_bool()
            .unwrap_or(false),
    }))
}

/// One line per setting `live` lacks; empty means converged.
#[must_use]
pub fn tailscale_drift(want: &Advertised, live: Option<&Advertised>) -> Vec<String> {
    let Some(live) = live else {
        return vec!["sign in to the tailnet".into()];
    };
    let mut drift = Vec::new();
    if live.tags != want.tags {
        drift.push(format!("advertise tags {}", want.tags.join(",")));
    }
    if live.routes != want.routes {
        drift.push(format!("advertise routes {}", want.routes.join(",")));
    }
    if live.ssh != want.ssh {
        drift.push(format!("set Tailscale SSH to {}", want.ssh));
    }
    if live.connector != want.connector {
        drift.push(format!("set the app connector to {}", want.connector));
    }
    drift
}

/// The shell command, run on the VM, that converges it. Tags change only
/// through `tailscale up`, which a signed-out node needs anyway and which
/// prints the sign-in URL for a Firm admin.
#[must_use]
pub fn tailscale_command(want: &Advertised, live: Option<&Advertised>) -> String {
    let app_routes: Vec<&str> = want
        .routes
        .iter()
        .map(String::as_str)
        .filter(|route| !EXIT_ROUTES.contains(route))
        .collect();
    let flags = format!(
        "--advertise-exit-node --advertise-routes={} --advertise-connector={} --ssh={}",
        app_routes.join(","),
        want.connector,
        want.ssh
    );
    match live {
        Some(live) if live.tags == want.tags => {
            format!("sudo tailscale set {flags} --auto-update")
        }
        _ => format!(
            "sudo tailscale up --reset --advertise-tags={} {flags} && sudo tailscale set --auto-update",
            want.tags.join(",")
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use wiremock::matchers::{body_partial_json, method, path, path_regex, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::super::client::StaticToken;
    use super::*;

    const PROJECT: &str = "example-egress";
    const APP: &str = "example-app";

    fn sites() -> Vec<Site> {
        parse_sites("north=example-north1-a:e2-micro:10.0.0.0/28").unwrap()
    }

    async fn server() -> (MockServer, GcpClient) {
        let server = MockServer::start().await;
        let client = GcpClient::new(Arc::new(StaticToken("t".into())))
            .with_base_url(GcpService::Compute, server.uri())
            .with_base_url(GcpService::Container, server.uri());
        (server, client)
    }

    const CLUSTER: &str = "/v1/projects/example-app/locations/example-north1/clusters/web";

    fn control_planes() -> Vec<ControlPlane> {
        parse_control_planes("example-app/example-north1/web").unwrap()
    }

    async fn cluster(server: &MockServer, endpoints: Value) {
        Mock::given(method("GET"))
            .and(path(CLUSTER))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"controlPlaneEndpointsConfig": endpoints})),
            )
            .mount(server)
            .await;
    }

    fn admitting(networks: &Value) -> Value {
        json!({"ipEndpointsConfig": {"authorizedNetworksConfig": networks}})
    }

    #[test]
    fn control_planes_parse_and_a_malformed_one_is_refused() {
        assert_eq!(control_planes()[0].cluster, "web");
        assert!(parse_control_planes("").unwrap().is_empty());
        for bad in ["web", "example-app/web", "a//web", "a/b/c/d"] {
            assert!(parse_control_planes(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn an_open_control_plane_is_limited_to_the_egress_addresses() {
        let (server, client) = server().await;
        egress_exists(&server).await;
        cluster(
            &server,
            admitting(&json!({"privateEndpointEnforcementEnabled": true})),
        )
        .await;
        Mock::given(method("PUT"))
            .and(path(CLUSTER))
            .and(body_partial_json(json!({"update": {
                "desiredControlPlaneEndpointsConfig": admitting(&json!({
                    "enabled": true,
                    "gcpPublicCidrsAccessEnabled": false,
                    "privateEndpointEnforcementEnabled": true,
                    "cidrBlocks": [{"cidrBlock": "192.0.2.10/32"}],
                }))
            }})))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"name": "op", "status": "DONE"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        for mode in [Mode::Check, Mode::Apply] {
            let drift = reconcile(&client, PROJECT, &sites(), &[], &control_planes(), mode)
                .await
                .unwrap();
            assert_eq!(
                drift,
                ["set the control plane of web in example-app to admit only 192.0.2.10/32"]
            );
        }
    }

    #[tokio::test]
    async fn only_an_exact_allowlist_without_google_addresses_is_converged() {
        let block = json!([{"cidrBlock": "192.0.2.10/32"}]);
        for (networks, converged) in [
            (
                json!({"enabled": true, "gcpPublicCidrsAccessEnabled": false, "cidrBlocks": block}),
                true,
            ),
            // GKE admits Google's public addresses unless told otherwise.
            (json!({"enabled": true, "cidrBlocks": block}), false),
            (
                json!({"enabled": true, "gcpPublicCidrsAccessEnabled": false, "cidrBlocks":
                    [{"cidrBlock": "192.0.2.10/32"}, {"cidrBlock": "0.0.0.0/0"}]}),
                false,
            ),
        ] {
            let (server, client) = server().await;
            egress_exists(&server).await;
            cluster(&server, admitting(&networks)).await;
            let planes = control_planes();
            let drift = reconcile(&client, PROJECT, &sites(), &[], &planes, Mode::Check)
                .await
                .unwrap();
            assert_eq!(drift.is_empty(), converged, "{networks}");
        }
    }

    #[tokio::test]
    async fn a_control_plane_that_cannot_be_gated_is_an_error() {
        let ranges = ["192.0.2.10/32".to_owned()];
        let gate = |client: GcpClient| async move {
            let plane = &control_planes()[0];
            converge_control_plane(&client, plane, &ranges, Mode::Apply, &mut Vec::new())
                .await
                .unwrap_err()
        };
        let (open_dns, client) = server().await;
        cluster(
            &open_dns,
            json!({"dnsEndpointConfig": {"allowExternalTraffic": true}}),
        )
        .await;
        assert!(gate.clone()(client)
            .await
            .to_string()
            .contains("DNS endpoint"));

        let (refusing, client) = server().await;
        cluster(&refusing, json!({})).await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&refusing)
            .await;
        assert!(matches!(
            gate.clone()(client).await,
            SetupError::BadStatus { status: 403, .. }
        ));

        let (_server, malformed) = super::super::client::answering(200, "<html>").await;
        assert!(matches!(
            gate(malformed).await,
            SetupError::Json {
                what: "container response",
                ..
            }
        ));
    }

    async fn exists(server: &MockServer, resource: &str, body: Value) {
        Mock::given(method("GET"))
            .and(path(format!("/compute/v1/projects/{resource}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    async fn egress_exists(server: &MockServer) {
        for resource in [
            format!("{PROJECT}/global/networks/{NETWORK}"),
            format!("{PROJECT}/global/firewalls/{NETWORK}-iap-ssh"),
            format!("{PROJECT}/global/firewalls/{NETWORK}-wireguard"),
            format!("{PROJECT}/regions/example-north1/subnetworks/{NETWORK}-north"),
            format!("{PROJECT}/zones/example-north1-a/instances/{NETWORK}-north"),
        ] {
            exists(server, &resource, json!({})).await;
        }
        addresses_exist(server).await;
    }

    async fn addresses_exist(server: &MockServer) {
        exists(
            server,
            &format!("{PROJECT}/regions/example-north1/addresses/{NETWORK}-north-ip"),
            json!({"address": "192.0.2.10"}),
        )
        .await;
        exists(
            server,
            &format!("{PROJECT}/regions/example-north1/addresses/{NETWORK}-north-ipv6"),
            json!({"address": "2001:db8::"}),
        )
        .await;
    }

    #[test]
    fn sites_parse_and_a_malformed_site_is_refused() {
        let site = &sites()[0];
        assert_eq!(site.region(), "example-north1");
        assert_eq!(site.address(), "firm-egress-north-ip");
        assert_eq!(site.vm(), "firm-egress-north");
        assert!(!site.exit_only);
        let exit = parse_sites("east=example-east1-a:e2-micro:10.0.0.16/28:exit").unwrap();
        assert!(exit[0].exit_only);
        for bad in [
            "",
            "north",
            "north=zone:e2-micro",
            "north=example-north1-a:e2-micro:10.0.0.0",
            "north=example-north1-a:e2-micro:10.0.0.0/28:app",
            "north=example-north1-a:e2-micro:10.0.0.0/28:exit:more",
        ] {
            assert!(parse_sites(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn an_unreadable_or_uncreatable_egress_resource_names_what_failed() {
        let (refusing, client) = server().await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/compute/v1/projects/{PROJECT}/global/networks/{NETWORK}"
            )))
            .respond_with(ResponseTemplate::new(500))
            .mount(&refusing)
            .await;
        let operation = |error: SetupError| error.refused().unwrap().0.to_owned();
        let unreadable = reconcile(&client, PROJECT, &sites(), &[], &[], Mode::Check)
            .await
            .unwrap_err();
        assert!(operation(unreadable).starts_with("read /compute/v1/projects/"));

        let (missing, client) = server().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&missing)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&missing)
            .await;
        let uncreatable = reconcile(&client, PROJECT, &sites(), &[], &[], Mode::Apply)
            .await
            .unwrap_err();
        assert_eq!(operation(uncreatable), format!("create networks {NETWORK}"));
    }

    #[tokio::test]
    async fn check_reports_every_missing_resource_and_writes_nothing() {
        let (server, client) = server().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;
        let armor = [(APP.to_owned(), "example-policy".to_owned())];
        let drift = reconcile(&client, PROJECT, &sites(), &armor, &[], Mode::Check)
            .await
            .unwrap();
        assert_eq!(drift.len(), 8, "{drift:?}");
        assert!(drift.contains(&"create addresses firm-egress-north-ipv6".to_owned()));
        assert!(drift.contains(&"create instances firm-egress-north".to_owned()));
        assert!(drift.last().unwrap().contains("Cloud Armor"));
    }

    #[tokio::test]
    async fn the_allow_rule_follows_the_reserved_addresses() {
        let (server, client) = server().await;
        egress_exists(&server).await;
        exists(
            &server,
            &format!("{APP}/global/securityPolicies/example-policy"),
            json!({"rules": [{"priority": 1000, "match": {"config": {"srcIpRanges": ["198.51.100.1/32"]}}}]}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/compute/v1/projects/{APP}/global/securityPolicies/example-policy/patchRule"
            )))
            .and(query_param("priority", "1000"))
            .and(body_partial_json(
                json!({"match": {"config": {"srcIpRanges": ["192.0.2.10/32"]}}}),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"name": "op", "status": "DONE"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let armor = [(APP.to_owned(), "example-policy".to_owned())];
        let drift = reconcile(&client, PROJECT, &sites(), &armor, &[], Mode::Apply)
            .await
            .unwrap();
        assert_eq!(drift.len(), 1, "{drift:?}");
    }

    #[tokio::test]
    async fn a_missing_vm_is_created_on_its_reserved_address() {
        let (server, client) = server().await;
        for resource in [
            format!("{PROJECT}/global/networks/{NETWORK}"),
            format!("{PROJECT}/global/firewalls/{NETWORK}-iap-ssh"),
            format!("{PROJECT}/global/firewalls/{NETWORK}-wireguard"),
            format!("{PROJECT}/regions/example-north1/subnetworks/{NETWORK}-north"),
        ] {
            exists(&server, &resource, json!({})).await;
        }
        addresses_exist(&server).await;
        let instance = format!("/compute/v1/projects/{PROJECT}/zones/example-north1-a/instances");
        Mock::given(method("GET"))
            .and(path(format!("{instance}/{NETWORK}-north")))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{instance}/{NETWORK}-north")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(instance))
            .and(body_partial_json(json!({"networkInterfaces": [{
                "stackType": "IPV4_IPV6",
                "accessConfigs": [{"natIP": "192.0.2.10"}],
                "ipv6AccessConfigs": [{"externalIpv6": "2001:db8::"}],
            }]})))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"name": "op", "status": "DONE"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex("/operations/op$"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"name": "op", "status": "DONE"})),
            )
            .mount(&server)
            .await;
        let drift = reconcile(&client, PROJECT, &sites(), &[], &[], Mode::Apply)
            .await
            .unwrap();
        assert_eq!(drift, vec!["create instances firm-egress-north".to_owned()]);
    }

    #[tokio::test]
    async fn an_exit_only_site_stays_out_of_the_allowlist() {
        let (server, client) = server().await;
        egress_exists(&server).await;
        exists(
            &server,
            &format!("{APP}/global/securityPolicies/example-policy"),
            json!({"rules": [{"priority": 1000, "match": {"config": {"srcIpRanges": ["192.0.2.10/32"]}}}]}),
        )
        .await;
        let mut sites = sites();
        let mut exit = parse_sites("east=example-east1-a:e2-micro:10.0.0.16/28:exit").unwrap();
        for resource in [
            format!("{PROJECT}/regions/example-east1/subnetworks/{NETWORK}-east"),
            format!("{PROJECT}/zones/example-east1-a/instances/{NETWORK}-east"),
            format!("{PROJECT}/regions/example-east1/addresses/{NETWORK}-east-ipv6"),
        ] {
            exists(&server, &resource, json!({})).await;
        }
        exists(
            &server,
            &format!("{PROJECT}/regions/example-east1/addresses/{NETWORK}-east-ip"),
            json!({"address": "198.51.100.7"}),
        )
        .await;
        sites.append(&mut exit);
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;
        let armor = [(APP.to_owned(), "example-policy".to_owned())];
        let drift = reconcile(&client, PROJECT, &sites, &armor, &[], Mode::Check)
            .await
            .unwrap();
        assert!(drift.is_empty(), "{drift:?}");
    }

    #[test]
    fn app_routes_parse_and_a_bad_route_is_refused() {
        assert_eq!(
            parse_routes(" 192.0.2.1/32, 2001:db8::/48 ,").unwrap(),
            vec!["192.0.2.1/32".to_owned(), "2001:db8::/48".to_owned()]
        );
        assert!(parse_routes("").unwrap().is_empty());
        for bad in ["192.0.2.1", "192.0.2.1/33", "2001:db8::/129", "host/24"] {
            assert!(parse_routes(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_application_site_advertises_more_than_an_exit_only_site() {
        let routes = vec!["192.0.2.1/32".to_owned()];
        let app = advertised(&sites()[0], &routes);
        assert_eq!(app.tags, vec![CONNECTOR_TAG, EGRESS_TAG]);
        assert_eq!(app.routes, vec!["0.0.0.0/0", "192.0.2.1/32", "::/0"]);
        assert!(app.ssh && app.connector);
        let exit = parse_sites("east=example-east1-a:e2-micro:10.0.0.16/28:exit").unwrap();
        let exit = advertised(&exit[0], &routes);
        assert_eq!(exit.tags, vec![EGRESS_TAG]);
        assert_eq!(exit.routes, vec!["0.0.0.0/0", "::/0"]);
        assert!(exit.ssh && !exit.connector);
    }

    #[test]
    fn a_node_reads_back_its_granted_tags_and_advertised_settings() {
        let node = json!({
            "prefs": {"LoggedOut": false, "RunSSH": true, "AdvertiseTags": ["tag:egress"],
                      "AdvertiseRoutes": ["::/0", "0.0.0.0/0"], "AppConnector": {"Advertise": false}},
            "status": {"Self": {"Tags": ["tag:egress", "tag:connector"]}},
        });
        let live = parse_node(&node.to_string()).unwrap().unwrap();
        assert_eq!(live.tags, vec![CONNECTOR_TAG, EGRESS_TAG]);
        assert_eq!(live.routes, vec!["0.0.0.0/0", "::/0"]);
        assert!(live.ssh && !live.connector);
        assert_eq!(
            parse_node(r#"{"prefs": {"LoggedOut": true}}"#).unwrap(),
            None
        );
        assert!(parse_node("not json").is_err());
    }

    #[test]
    fn drift_names_each_setting_and_picks_the_command_that_converges_it() {
        let routes = vec!["192.0.2.1/32".to_owned()];
        let want = advertised(&sites()[0], &routes);
        assert_eq!(tailscale_drift(&want, None), vec!["sign in to the tailnet"]);
        assert!(tailscale_drift(&want, Some(&want)).is_empty());
        let stale = Advertised {
            tags: vec![EGRESS_TAG.into()],
            routes: vec![],
            ssh: false,
            connector: false,
        };
        assert_eq!(tailscale_drift(&want, Some(&stale)).len(), 4);

        let up = tailscale_command(&want, Some(&stale));
        assert!(
            up.starts_with("sudo tailscale up --reset --advertise-tags=tag:connector,tag:egress"),
            "{up}"
        );
        assert!(
            up.contains("--advertise-routes=192.0.2.1/32 --advertise-connector=true --ssh=true"),
            "{up}"
        );
        assert!(up.ends_with("&& sudo tailscale set --auto-update"), "{up}");
        assert!(tailscale_command(&want, None).starts_with("sudo tailscale up"));
        let set = tailscale_command(
            &want,
            Some(&Advertised {
                routes: vec![],
                ..want.clone()
            }),
        );
        assert!(
            set.starts_with("sudo tailscale set --advertise-exit-node"),
            "{set}"
        );
        assert!(set.ends_with("--auto-update"), "{set}");
    }

    #[tokio::test]
    async fn a_changed_allow_list_is_reported_in_a_check_and_replaced_in_an_apply() {
        let (server, client) = server().await;
        let policy = format!("{APP}/global/securityPolicies/example-policy");
        exists(
            &server,
            &policy,
            json!({"rules": [{"priority": ALLOW_PRIORITY,
                "match": {"config": {"srcIpRanges": ["198.51.100.1/32"]}}}]}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path(format!("/compute/v1/projects/{policy}/patchRule")))
            .and(body_partial_json(json!({
                "match": {"config": {"srcIpRanges": ["192.0.2.1/32", "192.0.2.2/32"]}}
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"name": "op-1", "status": "DONE"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let ranges = ["192.0.2.2/32".to_string(), "192.0.2.1/32".to_string()];
        for mode in [Mode::Check, Mode::Apply] {
            let mut drift = Vec::new();
            converge_policy(&client, APP, "example-policy", &ranges, mode, &mut drift)
                .await
                .unwrap();
            assert_eq!(
                drift,
                ["set example-policy in example-app to allow 192.0.2.1/32, 192.0.2.2/32"]
            );
        }
        server.verify().await;
    }

    #[tokio::test]
    async fn a_malformed_compute_answer_is_never_a_converged_resource() {
        let (_server, malformed) = super::super::client::answering(200, "<html>").await;
        assert!(matches!(
            read(&malformed, "/compute/v1/anything").await,
            Err(SetupError::Json {
                what: "compute resource",
                ..
            })
        ));

        let (server, client) = server().await;
        exists(
            &server,
            &format!("{APP}/global/securityPolicies/example-policy"),
            json!({"rules": []}),
        )
        .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
            .mount(&server)
            .await;
        let ranges = ["192.0.2.1/32".to_string()];
        let mut drift = Vec::new();
        let patched = converge_policy(
            &client,
            APP,
            "example-policy",
            &ranges,
            Mode::Apply,
            &mut drift,
        )
        .await;
        assert!(matches!(
            patched,
            Err(SetupError::Json {
                what: "security policy patch response",
                ..
            })
        ));
        let inserted = converge_policy(
            &client,
            APP,
            "absent-policy",
            &ranges,
            Mode::Apply,
            &mut drift,
        )
        .await;
        assert!(matches!(
            inserted,
            Err(SetupError::Json {
                what: "compute insert response",
                ..
            })
        ));
    }

    /// Another run that created the resource first is not a failure: its resource is read back.
    #[tokio::test]
    async fn a_resource_created_meanwhile_is_read_back() {
        let (server, client) = server().await;
        let collection = format!("{APP}/global/securityPolicies");
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        exists(
            &server,
            &format!("{collection}/example-policy"),
            json!({"name": "example-policy"}),
        )
        .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(409))
            .mount(&server)
            .await;
        let mut drift = Vec::new();
        let found = ensure(
            &client,
            &format!("/compute/v1/projects/{collection}"),
            "example-policy",
            "/compute/v1/unused/{name}",
            json!({}),
            Mode::Apply,
            &mut drift,
        )
        .await
        .unwrap();
        assert_eq!(found.unwrap()["name"], "example-policy");
    }

    /// Two ranges where one is live is drift, and a refused patch names the policy.
    #[tokio::test]
    async fn a_refused_allow_rule_patch_names_the_policy() {
        let (server, client) = server().await;
        exists(
            &server,
            &format!("{APP}/global/securityPolicies/gate"),
            json!({"rules": [{"priority": ALLOW_PRIORITY,
                "match": {"config": {"srcIpRanges": ["192.0.2.10/32"]}}}]}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/compute/v1/projects/{APP}/global/securityPolicies/gate/patchRule"
            )))
            .respond_with(ResponseTemplate::new(412).set_body_string("stale"))
            .expect(1)
            .mount(&server)
            .await;
        let want = ["192.0.2.10/32".to_owned(), "192.0.2.11/32".to_owned()];
        let mut drift = Vec::new();
        let refused = converge_policy(&client, APP, "gate", &want, Mode::Apply, &mut drift).await;
        assert!(matches!(
            refused,
            Err(SetupError::BadStatus { operation, status: 412, .. })
                if operation == "patch the allow rule of gate"
        ));
        assert_eq!(drift.len(), 1);
    }

    /// Checking a project without the policy reports the drift and creates nothing.
    #[tokio::test]
    async fn checking_a_missing_policy_only_reports_it() {
        let (server, client) = server().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let mut drift = Vec::new();
        let want = ["192.0.2.10/32".to_owned()];
        converge_policy(&client, APP, "gate", &want, Mode::Check, &mut drift)
            .await
            .unwrap();
        assert_eq!(drift.len(), 1);
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().all(|request| request.method == "GET"));
    }
}
