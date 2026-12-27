# Secrets go straight into the runtime env file via `finances secrets put` (infra/deploy).
output "tunnel_token" {
  value     = cloudflare_zero_trust_tunnel_cloudflared.app.tunnel_token
  sensitive = true
}

output "oidc_client_id" {
  value = var.oidc_client_id
}

output "public_url" {
  value = local.public_url
}

output "public_alias_host" {
  value = local.alias_hostname
}

output "oidc_issuer" {
  value = var.oidc_issuer
}

# Cloudflare Access's token on every request: its issuer and this app's AUD tag.
output "access_team_domain" {
  value = var.access_team_domain
}

output "access_aud" {
  value = cloudflare_zero_trust_access_application.app.aud
}
