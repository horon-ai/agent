--!strict
-- Tern owns the ACP transport, including permission requests and session replay.
local adapter = tern.plugin.dir .. "/acp.sh"
local function exe_stem(word: string): string
    local base = word:match("([^/\\]+)$") or word
    return (base:lower():gsub("%.exe$", ""):gsub("%.cmd$", ""):gsub("%.bat$", ""))
end

local function is_horon_bin(word: string?): boolean
    if not word then return false end
    local stem = exe_stem(word)
    return stem == "horon" or stem == "horon-agent" or stem == "horon-tui" or stem == "hrn"
end

local function is_horon_acp_entry(command: string?, args: { string }?): boolean
    if not command or not args or args[1] ~= "acp" then
        return false
    end
    local stem = exe_stem(command)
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

local function split_words(line: string?): { string }
    local words: { string } = {}
    if not line or line == "" then return words end
    local i, len = 1, #line
    while i <= len do
        while i <= len and line:sub(i, i):match("%s") do i += 1 end
        if i > len then break end
        local parts: { string } = {}
        local quote: string? = nil
        while i <= len do
            local ch = line:sub(i, i)
            if quote then
                if ch == quote then
                    quote = nil
                elseif ch == "\\" and quote == '"' and i < len then
                    i += 1
                    table.insert(parts, line:sub(i, i))
                else
                    table.insert(parts, ch)
                end
            elseif ch == "'" or ch == '"' then
                quote = ch
            elseif ch == "\\" and i < len then
                i += 1
                table.insert(parts, line:sub(i, i))
            elseif ch:match("%s") then
                break
            else
                table.insert(parts, ch)
            end
            i += 1
        end
        table.insert(words, table.concat(parts))
    end
    return words
end

local function is_env_assignment(word: string): boolean
    return word:match("^[A-Za-z_][A-Za-z0-9_]*=") ~= nil
end

local function skip_shell_prefix(words: { string }, start: number): number
    local i = start
    while i <= #words do
        local w = words[i]
        if is_env_assignment(w) then
            i += 1
        elseif w == "env" then
            i += 1
            while i <= #words do
                local arg = words[i]
                if arg == "--" then
                    i += 1
                    break
                elseif arg == "-u" or arg == "-C" or arg == "-S" then
                    i += 2
                elseif arg:sub(1, 1) == "-" or is_env_assignment(arg) then
                    i += 1
                else
                    break
                end
            end
        elseif w == "command" or w == "exec" then
            i += 1
            while i <= #words do
                local arg = words[i]
                if arg == "--" then
                    i += 1
                    break
                elseif arg:sub(1, 1) == "-" then
                    i += 1
                else
                    break
                end
            end
        else
            break
        end
    end
    return i
end

local ACP_VALUE_FLAGS: { [string]: boolean } = {
    ["--model"] = true,
    ["--effort"] = true,
    ["--mode"] = true,
    ["--prompt"] = true,
    ["--add-dir"] = true,
    ["--cwd"] = true,
    ["-m"] = true,
    ["-p"] = true,
    ["-C"] = true,
}

-- `horon`, `TERN_TSP=0 horon`, `tern acp horon`, `tern plain horon` and a
-- restored `tern acp --resume horon:<session>`, by any path.
local function runs_horon(line: string?): boolean
    local words = split_words(line)
    local i = skip_shell_prefix(words, 1)
    local program = words[i]
    if not program then return false end
    if is_horon_bin(program) then return true end
    if exe_stem(program) ~= "tern" then return false end
    local sub = words[i + 1]
    if sub == "plain" then
        local target_idx = skip_shell_prefix(words, i + 2)
        return is_horon_bin(words[target_idx])
    end
    if sub ~= "acp" then return false end
    local j = i + 2
    while j <= #words do
        local w = words[j]
        if w == "--" then
            return is_horon_bin(words[j + 1])
        elseif w == "--resume" or w == "--fork" then
            local target = words[j + 1]
            if target and target:lower():sub(1, 6) == "horon:" then
                return true
            end
            j += 2
        elseif w:sub(1, 9) == "--resume=" or w:sub(1, 7) == "--fork=" then
            local val = w:match("=(.*)$")
            if val and val:lower():sub(1, 6) == "horon:" then
                return true
            end
            j += 1
        elseif w:sub(1, 8) == "--typed=" then
            return is_horon_bin(w:sub(9))
        elseif w == "--typed" then
            return is_horon_bin(words[j + 1])
        elseif ACP_VALUE_FLAGS[w] then
            j += 2
        elseif w:sub(1, 1) == "-" then
            j += 1
        else
            return is_horon_bin(w)
        end
    end
    return false
end

-- Tern calls every ACP agent `agent`, so Horon's panes are picked by id.
local ICON_CSS = [[
.tn-dk-c:is(PANES) { background: var(--horon-tile) center / 100% 100% no-repeat; }
.tn-dk-c:is(PANES) > *, .tn-face:is(PANES) > * { display: none; }
.tn-face:is(PANES)::before {
    content: '';
    display: block;
    width: 100%;
    height: 100%;
    background: currentColor;
    mask: var(--horon-mark) center / contain no-repeat;
}
]]
local styled = ""
local function style_icons(cx: WindowCx)
    local commands: { [number]: string? } = {}
    local active: { [number]: boolean } = {}
    local agent_list = cx.agents:list()
    for _, agent in ipairs(agent_list) do
        commands[agent.pane] = agent.command
        active[agent.pane] = agent.state ~= "exited"
    end
    local seen: { [number]: boolean } = {}
    local matched: { number } = {}
    for _, pane in ipairs(cx.session:panes()) do
        seen[pane.pane] = true
        local is_horon = if pane.running
            then runs_horon(pane.running.line) or (active[pane.pane] == true and runs_horon(commands[pane.pane]))
            else runs_horon(commands[pane.pane])
        if is_horon then
            table.insert(matched, pane.pane)
        end
    end
    -- Keep icons for Horon panes in other sessions (sidebar, palette, parked cards).
    for _, agent in ipairs(agent_list) do
        if not seen[agent.pane] and runs_horon(agent.command) then
            seen[agent.pane] = true
            table.insert(matched, agent.pane)
        end
    end
    table.sort(matched)
    local ids = {}
    for _, pane_id in ipairs(matched) do
        table.insert(ids, `[data-pane='{pane_id}']`)
    end
    local panes = table.concat(ids, ", ")
    if panes == styled then return end
    styled = panes
    tern.css("icons", if panes == "" then "" else (ICON_CSS:gsub("PANES", panes)))
end

for _, event in {
    "command_started",
    "command_finished",
    "agent_state",
    "pane_created",
    "pane_closed",
    "focus",
    "session_ended",
} do
    tern.on(event :: any, function(_, cx) style_icons(cx) end)
end

local registered = false
tern.on("window_start", function(cx)
    registered = register(cx)
    style_icons(cx)
end)

-- A hot reload keeps the window and skips window_start. The timer gets a
-- fresh window context even if the user stays on the current tab.
tern.timer(250, function(cx)
    if not cx then return end
    if not registered then register(cx) end
    style_icons(cx)
end)

local function directory(cx: WindowCx): string?
    local pane = cx.session:pane("@focused")
    return if pane and pane.cwd ~= "" then pane.cwd else nil
end

local function launch(id: string, title: string, command: string, plain: boolean?)
    tern.command({
        id = id,
        title = title,
        icon = if plain then "terminal" else "horon",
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
    icon = "horon",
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
