if not metadata_consistent() then return -2 end
local now = clock_ms()
local ttl = tonumber(ARGV[1])
cleanup_expired(now)
local max_ips = tonumber(ARGV[2])
local max_connections = tonumber(ARGV[3])
local ip = ARGV[4]
local session = ARGV[5]
local record = redis.call('HGET', KEYS[2], session)
if record then
    if record ~= ARGV[6] .. '|' .. ip then return 4 end
    redis.call('ZADD', KEYS[1], now + ttl, session)
    redis.call('ZADD', KEYS[5], tonumber(ARGV[7]), session)
    preserve_ttl(ttl)
    return 1
end
-- Existing locally admitted sessions survive an outage, even if their total
-- exceeds the newly visible global quota. Count every restored session so
-- subsequent genuinely new admissions are rejected until usage decreases.
local restoring = ARGV[8] == '1'
if not restoring and ip ~= untracked_ip and max_ips > 0 and redis.call('HEXISTS', KEYS[3], ip) == 0
    and tonumber(redis.call('HGET', KEYS[3], '__ip_count') or '0') >= max_ips then
    return 2
end
if not restoring and max_connections > 0
    and tonumber(redis.call('HGET', KEYS[3], '__conn') or '0') >= max_connections then
    return 3
end
redis.call('ZADD', KEYS[1], now + ttl, session)
redis.call('ZADD', KEYS[5], tonumber(ARGV[7]), session)
redis.call('HSET', KEYS[2], session, ARGV[6] .. '|' .. ip)
redis.call('HINCRBY', KEYS[3], '__conn', 1)
redis.call('HSETNX', KEYS[3], '__ip_count', 0)
if ip ~= untracked_ip and redis.call('HEXISTS', KEYS[3], ip) == 0 then
    redis.call('HINCRBY', KEYS[3], '__ip_count', 1)
end
redis.call('HINCRBY', KEYS[3], ip, 1)
preserve_ttl(ttl)
return 1
