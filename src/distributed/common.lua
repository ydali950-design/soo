-- All scripts use the same five keys in one user-specific Redis cluster slot:
-- leases, lease_ips, state, rate, speeds.
-- A reserved non-IP identity retains connection/rate ownership without using
-- the global IP quota. IpAddr input cannot collide with this marker.
local untracked_ip = '__untracked_ip'
local function clock_ms()
    local clock = redis.call('TIME')
    return tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
end

-- Lease metadata shares an expiry and must disappear together. Never treat a
-- single evicted/deleted metadata key as empty quota or unlimited bandwidth.
local function metadata_consistent()
    local leases = redis.call('ZCARD', KEYS[1])
    local records = redis.call('HLEN', KEYS[2])
    local speeds = redis.call('ZCARD', KEYS[5])
    local connections = tonumber(redis.call('HGET', KEYS[3], '__conn') or '0')
    local ip_count = tonumber(redis.call('HGET', KEYS[3], '__ip_count') or '0')
    if leases ~= records or leases ~= speeds or leases ~= connections then return false end
    local entries = redis.call('HGETALL', KEYS[3])
    local actual_ips = 0
    local actual_connections = 0
    for index = 1, #entries, 2 do
        local name = entries[index]
        if name ~= '__conn' and name ~= '__ip_count' then
            local count = tonumber(entries[index + 1])
            if not count or count <= 0 or count ~= math.floor(count) then return false end
            if name ~= untracked_ip then actual_ips = actual_ips + 1 end
            actual_connections = actual_connections + count
        end
    end
    if actual_ips ~= ip_count or actual_connections ~= leases then return false end
    if leases > 0 and (redis.call('HEXISTS', KEYS[3], '__conn') == 0
        or redis.call('HEXISTS', KEYS[3], '__ip_count') == 0) then return false end
    return true
end

local function remove_source_count(ip)
    local count = redis.call('HINCRBY', KEYS[3], ip, -1)
    if count <= 0 then
        redis.call('HDEL', KEYS[3], ip)
        if ip ~= untracked_ip then redis.call('HINCRBY', KEYS[3], '__ip_count', -1) end
    end
end

local function cleanup_expired(now)
    local expired = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', now)
    for _, session in ipairs(expired) do
        local record = redis.call('HGET', KEYS[2], session)
        if record then
            local split = string.find(record, '|', 1, true)
            local ip = string.sub(record, split + 1)
            remove_source_count(ip)
            redis.call('HINCRBY', KEYS[3], '__conn', -1)
        end
        redis.call('HDEL', KEYS[2], session)
        redis.call('ZREM', KEYS[1], session)
        redis.call('ZREM', KEYS[5], session)
    end
end

local function preserve_ttl(ttl)
    local latest = redis.call('ZREVRANGE', KEYS[1], 0, 0, 'WITHSCORES')
    local keep_until = tonumber(latest[2]) + ttl
    for _, index in ipairs({1, 2, 3, 5}) do
        redis.call('PEXPIREAT', KEYS[index], keep_until)
    end
end

