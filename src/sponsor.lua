-- godl has mpv skip the sponsor parts of YouTube videos with this. It goes
-- by the chapters yt-dlp marked them with, and by what godl passes on.

local CHAPTER = "[SponsorBlock]:"
local parts = {}     -- from and to, in seconds
local watched        -- the one that plays, as it was gone to by hand
local ours = false   -- the jump under way is this script's
local jumped = false

local function add(from, to, length)
    if to - from < 1 then return end
    -- A file is no longer what was marked if it has another length.
    local is = mp.get_property_number("duration", 0)
    if length > 0 and is > 0 then
        local off = math.abs(is - length)
        if off >= 1 and (off >= 5 or off / (to - from) >= 0.05) then return end
    end
    table.insert(parts, { from = from <= 1 and 0 or from, to = to })
end

local function gather()
    parts = {}
    local chapters = mp.get_property_native("chapter-list", {})
    for i, c in ipairs(chapters) do
        if (c.title or ""):sub(1, #CHAPTER) == CHAPTER then
            local after = chapters[i + 1]
            add(c.time, after and after.time or mp.get_property_number("duration", c.time), 0)
        end
    end
    -- Those are for the one file godl has it play, and not for the next.
    if mp.get_property_number("playlist-pos", 0) == 0 then
        for one in (mp.get_opt("godl-sponsor-parts") or ""):gmatch("[^/]+") do
            local from, to, length = one:match("^([%d.]+)-([%d.]+)-([%d.]+)$")
            if from then add(tonumber(from), tonumber(to), tonumber(length)) end
        end
    end
    table.sort(parts, function(a, b) return a.from < b.from end)
    local all = {}
    for _, p in ipairs(parts) do
        local last = all[#all]
        if last and p.from - last.to <= 1 then
            last.to = math.max(last.to, p.to)
        else
            table.insert(all, p)
        end
    end
    parts = all
end

-- The one that's playing at a time.
local function at(t)
    for _, p in ipairs(parts) do
        if t >= p.from and t < p.to - 0.3 then return p end
    end
end

local function look(_, t)
    -- Until a jump has arrived, the time is still the one before.
    if not t or jumped or mp.get_property_bool("seeking") then return end
    local p = at(t)
    if not p then
        if watched and t >= watched.to - 0.3 then watched = nil end
        return
    end
    if p == watched then return end
    -- Whatever is there afterwards, it isn't skipped twice.
    watched, ours = p, true
    mp.commandv("seek", p.to, "absolute+exact")
    mp.osd_message("Skipped sponsor", 3)
end

mp.register_event("start-file", function() parts, watched, ours, jumped = {}, nil, false, false end)
mp.register_event("file-loaded", gather)
mp.register_event("seek", function() jumped = true end)
mp.register_event("playback-restart", function()
    if jumped and not ours then watched = at(mp.get_property_number("time-pos", -1)) end
    jumped, ours = false, false
end)
mp.observe_property("time-pos", "number", look)
