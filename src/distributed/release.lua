if not metadata_consistent() then return -2 end
if redis.call('HGET', KEYS[2], ARGV[1]) ~= ARGV[2] .. '|' .. ARGV[3] then return 0 end
redis.call('HDEL', KEYS[2], ARGV[1])
redis.call('ZREM', KEYS[1], ARGV[1])
redis.call('ZREM', KEYS[5], ARGV[1])
local count = redis.call('HINCRBY', KEYS[3], ARGV[3], -1)
if count <= 0 then
    redis.call('HDEL', KEYS[3], ARGV[3])
    redis.call('HINCRBY', KEYS[3], '__ip_count', -1)
end
local connections = redis.call('HINCRBY', KEYS[3], '__conn', -1)
if connections <= 0 then
    -- Keep the token bucket until its own idle TTL expires. Reconnecting must
    -- not mint a fresh initial burst for the same user.
    redis.call('DEL', KEYS[1], KEYS[2], KEYS[3], KEYS[5])
end
return 1
