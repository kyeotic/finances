-- A notification opens the installation that subscribed. Existing devices use PUBLIC_URL.
ALTER TABLE push_devices ADD COLUMN origin TEXT;
