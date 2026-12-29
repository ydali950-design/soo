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
    redis.call('DEL', KEYS[1], KEYS[2], KEYS[3], KEYS[4], KEYS[5])
end
return 1
