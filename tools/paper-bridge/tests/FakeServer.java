package io.github.teighto.zerqon.paper;

import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Optional;
import java.util.UUID;

/** A server with one flat stone world and the players a test puts in. */
final class FakeServer implements ServerView {
    static final UUID WORLD = new UUID(2, 1);
    final Map<UUID, PlayerData> online = new LinkedHashMap<>();
    final List<String> asked = new ArrayList<>();

    static PlayerData player(UUID uuid, int session, String name, double x, boolean operator) {
        return new PlayerData(uuid, session, session, name, WORLD, new Position(x, 64, 0.5, 0, 0), operator, true);
    }
    PlayerData join(PlayerData player) { online.put(player.uuid(), player); return player; }

    @Override public List<PlayerData> onlinePlayers() { asked.add("online_players"); return List.copyOf(online.values()); }
    @Override public Optional<PlayerData> player(UUID uuid, Integer session) { return Optional.ofNullable(online.get(uuid)).filter(player -> session == null || session == player.sessionId()); }
    @Override public List<WorldData> worlds() { return List.of(new WorldData(WORLD, "world", "minecraft:overworld", "minecraft:overworld", "NORMAL", -64, 320, new Position(0.5, 64, 0.5, 0, 0))); }
    @Override public PlayerData eventPlayer() { return null; }
    @Override public JsonObject ask(JsonObject query) {
        String name = query.get("query").getAsString();
        asked.add(name);
        return JsonParser.parseString(switch (name) {
            case "section" -> query.get("y").getAsInt() < 4 ? "{palette:['minecraft:stone'],runs:[4096,0]}" : "{palette:['minecraft:air'],runs:[4096,0]}";
            case "player_state" -> "{state:{health:20,max_health:20,absorption:0,food:20,saturation:5,exhaustion:0,air:300,fire:0,gamemode:'survival',level:0,exp:0,total_exp:0,flying:false,allow_flight:false,fly_speed:0.05,walk_speed:0.1,sneaking:false,sprinting:false,on_ground:true,address:'127.0.0.1',port:4000,ping:5,locale:'en_us',view_distance:8,main_hand:'right',effects:[]}}";
            case "world_state" -> "{seed:'5',time:1000,game_time:1000,rain:0,thunder:0,weather_ticks:1000,difficulty:'normal',rules:{}}";
            case "biome" -> "{biome:'minecraft:plains'}";
            case "light" -> "{sky:15,block:0}";
            case "drops" -> "{items:[]}";
            case "entities" -> "{entities:[]}";
            case "inventory" -> "{items:[" + "null,".repeat(40) + "null],held:0}";
            case "ender_chest" -> "{items:[" + "null,".repeat(26) + "null]}";
            case "server_info" -> "{max_players:20,port:25565,ip:'',view_distance:8,simulation_distance:8,online_mode:false,whitelist:false,allow_flight:false,hardcore:false,generate_structures:true,spawn_protection:0,default_gamemode:'survival',motd:'A server',tps:[20,20,20],mspt:1.5,operators:[],whitelisted:[],banned:[],banned_addresses:[]}";
            case "block_facts" -> "{blocks:[]}";
            case "advancements" -> "{advancements:[{id:'test:root',parent:null,display:null,criteria:['a','b'],requirements:[['a','b']]},{id:'test:child',parent:'test:root',criteria:['a','b'],requirements:[['a'],['b']],display:{title:'Child',description:'More',icon:{item:'minecraft:stick',count:1},frame:'GOAL',toast:true,announce:false,hidden:true,background:null}}]}";
            case "recipes" -> "{recipes:['minecraft:bread','minecraft:stick']}";
            case "journal" -> switch (query.get("part").getAsString()) {
                case "statistics" -> "{statistics:{'minecraft:custom':{'minecraft:play_time':40},'minecraft:mined':{'minecraft:stone':7}}}";
                case "recipes" -> "{recipes:['minecraft:stick']}";
                default -> "{criteria:{a:1000}}";
            };
            case "item_facts" -> "{items:{},attributes:{'minecraft:max_health':[20,1,1024]}}";
            default -> throw new UnsupportedOperationException("query " + name);
        }).getAsJsonObject();
    }
}
