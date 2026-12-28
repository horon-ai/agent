--!strict
-- Tern owns the ACP transport, including permission requests and session replay.
local adapter = tern.plugin.dir .. "/acp.sh"
local function is_horon_acp_entry(command: string?, args: { string }?): boolean
    if not command or not args or args[1] ~= "acp" then
        return false
    end
    local base = command:match("([^/\\]+)$") or command
    local stem = base:lower():gsub("%.exe$", ""):gsub("%.cmd$", ""):gsub("%.bat$", "")
    return stem == "horon" or stem == "horon-agent" or stem == "hrn"
end

local function register(cx: WindowCx): boolean
    local agents = cx.settings:get("agents.custom")
    for _, agent in ipairs(agents) do
        if agent.id == "horon" then
            if agent.command == "sh" and agent.args and agent.args[1] == adapter then
                if agent.name == "Horon Agent" then
                    agent.name = "Horon"
                    cx.settings:set("agents.custom", agents)
                end
                return true
            end
            if is_horon_acp_entry(agent.command, agent.args) then
                return true
            end
            cx:toast("error", "Horon", "The custom agent ID 'horon' is in use. Rename it in Settings → Agents.")
            return false
        end
    end
    table.insert(agents, { id = "horon", name = "Horon", command = "sh", args = { adapter } })
    cx.settings:set("agents.custom", agents)
    return true
end

local registered = false
tern.on("window_start", function(cx)
    registered = register(cx)
end)

-- A hot reload keeps the window and skips window_start. The timer gets a
-- fresh window context even if the user stays on the current tab.
tern.timer(250, function(cx)
    if cx and not registered then register(cx) end
end)

local function directory(cx: WindowCx): string?
    local pane = cx.session:pane("@focused")
    return if pane and pane.cwd ~= "" then pane.cwd else nil
end

local function launch(id: string, title: string, command: string, plain: boolean?)
    tern.command({
        id = id,
        title = title,
        icon = if plain then "terminal" else "sparkle",
        run = function(cx)
            if plain or register(cx) then
                cx.layout:new_tab({ cwd = directory(cx), command = command })
            end
        end,
    })
end

launch("chat", "Horon: New chat", "tern acp horon")
launch("resume", "Horon: Browse sessions", "tern acp horon --sessions")
launch("continue", "Horon: Continue last session", "tern acp horon --continue")
launch("terminal", "Horon: Open terminal", "tern plain horon", true)

tern.command({
    id = "ask",
    title = "Horon: Ask in a new chat",
    icon = "sparkle",
    run = function(cx)
        local cwd = directory(cx)
        if not cwd or not register(cx) then return end
        cx:prompt({ placeholder = "Ask Horon", action = "Send", icon = "sparkle" })
            :next(function(text, err, nextCx)
                if not nextCx then return end
                if err then
                    nextCx:toast("error", "Horon", tostring(err))
                elseif text and text:match("%S") then
                    -- Never put the user's prompt on a shell command line.
                    nextCx.agents:start({ command = "tern acp horon", cwd = cwd, prompt = text })
                end
            end)
    end,
})
