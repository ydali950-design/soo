-- All scripts use the same five keys in one user-specific Redis cluster slot:
-- leases, lease_ips, state, rate, speeds.
local function clock_ms()
    local clock = redis.call('TIME')
    return tonumber(clock[1]) * 1000 + math.floor(tonumber(clock[2]) / 1000)
end

local function cleanup_expired(now)
    local expired = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', now)
    for _, session in ipairs(expired) do
        local record = redis.call('HGET', KEYS[2], session)
        if record then
            local split = string.find(record, '|', 1, true)
            local ip = string.sub(record, split + 1)
            local count = redis.call('HINCRBY', KEYS[3], ip, -1)
            if count <= 0 then
                redis.call('HDEL', KEYS[3], ip)
                redis.call('HINCRBY', KEYS[3], '__ip_count', -1)
            end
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

