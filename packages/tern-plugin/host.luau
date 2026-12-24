--!strict
-- Only new Tern panes see the launcher. Preserve the host's other PATH entries.
local bin = tern.plugin.dir .. "/bin"
if not bin:find(":", 1, true) then
    tern.on("spawn", function(spec: SpawnSpec)
        local env = spec.env
        -- The TUI binary also sees this when a shell bypasses our PATH.
        env.HORON_TERN_CHAT = "1"
        -- Tern restores this prefix after the login shell has read startup files.
        local prefix = env.TERN_PATH_PREPEND
        env.TERN_PATH_PREPEND = if prefix and prefix ~= "" then bin .. ":" .. prefix else bin
        return spec
    end)
end
