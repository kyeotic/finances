# Both public hostnames → the app's container, through a Cloudflare tunnel (cloudflared in the stack).
resource "random_id" "tunnel_secret" {
  byte_length = 32
}

resource "cloudflare_zero_trust_tunnel_cloudflared" "app" {
  account_id = local.cloudflare_account_id
  name       = "${local.app}-tunnel"
  secret     = random_id.tunnel_secret.b64_std
}

resource "cloudflare_zero_trust_tunnel_cloudflared_config" "app" {
  account_id = local.cloudflare_account_id
  tunnel_id  = cloudflare_zero_trust_tunnel_cloudflared.app.id

  config {
    dynamic "ingress_rule" {
      for_each = local.hostnames
      content {
        hostname = ingress_rule.value
        service  = "http://${local.app}:8080" # the service name in infra/compose.yaml
      }
    }
    ingress_rule {
      service = "http_status:404"
    }
  }
}

resource "cloudflare_record" "app" {
  zone_id = data.cloudflare_zone.root.id
  name    = var.subdomain
  content = "${cloudflare_zero_trust_tunnel_cloudflared.app.id}.cfargotunnel.com"
  type    = "CNAME"
  proxied = true
}

resource "cloudflare_record" "kyeeper" {
  zone_id = data.cloudflare_zone.root.id
  name    = local.alias_hostname
  content = cloudflare_record.app.content
  type    = "CNAME"
  proxied = true

  depends_on = [cloudflare_zero_trust_access_policy.allow, cloudflare_zero_trust_tunnel_cloudflared_config.app]
}
