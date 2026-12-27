# Cloudflare Access in front of the app. Its identity provider is the same Auth0 application the app
# logs in with. The homelab repo owns it (infra/dns/mealie.tf); this only looks it up.
data "cloudflare_zero_trust_access_identity_provider" "auth0" {
  account_id = local.cloudflare_account_id
  name       = var.access_idp_name
}

resource "cloudflare_zero_trust_access_application" "app" {
  zone_id                   = data.cloudflare_zone.root.id
  name                      = "Kyeeper" # shown on Access's own pages
  domain                    = local.hostname
  type                      = "self_hosted"
  session_duration          = "720h" # 30 days, like the app's cookie
  allowed_idps              = [data.cloudflare_zero_trust_access_identity_provider.auth0.id]
  auto_redirect_to_identity = true # straight to Auth0, no Cloudflare login picker

  # One policy and one audience for both names.
  dynamic "destinations" {
    for_each = local.hostnames
    content {
      type = "public"
      uri  = destinations.value
    }
  }
}

# Anyone with an account in the Auth0 tenant may use the app; each gets their own user. The tenant
# has no open sign-up, and that is all that keeps strangers out.
resource "cloudflare_zero_trust_access_policy" "allow" {
  zone_id        = data.cloudflare_zone.root.id
  application_id = cloudflare_zero_trust_access_application.app.id
  name           = "Allow Auth0 users"
  decision       = "allow"
  precedence     = 1

  include {
    login_method = [data.cloudflare_zero_trust_access_identity_provider.auth0.id]
  }
}
