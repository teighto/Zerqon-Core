use super::*;
use crate::Crop;

impl Catalog {
    pub fn farm_item(item: &str) -> bool {
        Crop::from_seed(item).is_some() || sapling(item) || matches!(item,
            "minecraft:sugar_cane" | "minecraft:cactus" | "minecraft:sweet_berries" |
            "minecraft:nether_wart" | "minecraft:bone_meal")
    }

    pub fn growing_plant(key: &str) -> bool {
        Crop::from_block(key).is_some() || sapling(key) || matches!(key,
            "minecraft:sugar_cane" | "minecraft:cactus" | "minecraft:sweet_berry_bush" |
            "minecraft:nether_wart")
    }

    pub fn plan_plant_growth(&self, view:&impl BlockView, bounds:Bounds, at:Position, roll:u32) -> Result<EditPlan,BuildError> {
        if !bounds.valid() || !bounds.contains(at) {return Err(BuildError::OutOfBounds);}
        let mut reads=Reads::new(self,view,bounds);
        grow(&mut reads,at,false,roll)?;
        Ok(reads.finish())
    }
}

fn sapling(key:&str) -> bool {
    matches!(key, "minecraft:oak_sapling" | "minecraft:birch_sapling" |
        "minecraft:spruce_sapling" | "minecraft:acacia_sapling" | "minecraft:jungle_sapling" |
        "minecraft:cherry_sapling" | "minecraft:dark_oak_sapling" | "minecraft:pale_oak_sapling" |
        "minecraft:poplar_sapling")
}

fn soil(key:&str)->bool {
    matches!(key, "minecraft:grass_block" | "minecraft:dirt" | "minecraft:coarse_dirt" |
        "minecraft:rooted_dirt" | "minecraft:podzol" | "minecraft:mycelium" | "minecraft:moss_block" |
        "minecraft:pale_moss_block" | "minecraft:farmland")
}

fn step(pos:Position,face:Direction)->Result<Position,BuildError>{
    pos.relative(face).ok_or(BuildError::OutOfBounds)
}

fn supported<V:BlockView>(reads:&mut Reads<'_,V>,pos:Position,key:&str) -> Result<bool,BuildError>{
    let under=step(pos,Direction::Down)?;
    let support=reads.get(under)?;
    let below=support.key();
    let sand=matches!(below,"minecraft:sand"|"minecraft:red_sand");
    match key {
        "minecraft:sugar_cane" => {
            if below==key {return Ok(true);}
            if !sand && !soil(below) {return Ok(false);}
            for d in Direction::HORIZONTAL {
                let beside=reads.get(step(under,d)?)?;
                if matches!(beside.key(),"minecraft:water"|"minecraft:frosted_ice") ||
                  beside.property("waterlogged")==Some("true") {return Ok(true);}
            }
            Ok(false)
        }
        "minecraft:cactus" => {
            if !sand && below!=key {return Ok(false);}
            for d in Direction::HORIZONTAL {
                let beside=reads.get(step(pos,d)?)?;
                if beside.key()=="minecraft:lava" || !beside.collision().is_ok_and(|s|s.is_empty()) {return Ok(false);}
            }
            Ok(!reads.get(step(pos,Direction::Up)?)?.has_fluid())
        }
        "minecraft:nether_wart" => Ok(below=="minecraft:soul_sand"),
        "minecraft:sweet_berry_bush" => Ok(soil(below)),
        _ if sapling(key) => Ok(soil(below)),
        _ => Ok(below=="minecraft:farmland"),
    }
}

pub(super) fn plant<V:BlockView>(reads:&mut Reads<'_,V>,at:Position,item:&str)->Result<(),BuildError>{
    let key=match item {
        "minecraft:sweet_berries"=>"minecraft:sweet_berry_bush",
        _=>match Crop::from_seed(item) {
            Some(crop)=>crop.block(),
            None=>item,
        },
    };
    if reads.get(at)?.is_air() && supported(reads,at,key)? {
        reads.set(at,reads.catalog.resolve(key,&BTreeMap::new())?)?;
    }
    Ok(())
}

fn fruit<V:BlockView>(reads:&mut Reads<'_,V>,at:Position,kind:Crop,roll:u32)->Result<(),BuildError>{
    let d=Direction::HORIZONTAL[(roll as usize>>5)%4];
    let spot=step(at,d)?;
    if !reads.get(spot)?.is_air() || !soil(reads.get(step(spot,Direction::Down)?)?.key()) {
        return Ok(());
    }
    let (fruit,attached)=if kind==Crop::Melon {
        ("minecraft:melon","minecraft:attached_melon_stem")
    }else{
        ("minecraft:pumpkin","minecraft:attached_pumpkin_stem")
    };
    reads.set(spot,reads.catalog.resolve(fruit,&BTreeMap::new())?)?;
    reads.set(at,reads.catalog.resolve(attached,&BTreeMap::from([("facing".to_string(),d.name().to_owned())]))?)
}

pub(super) fn grow<V:BlockView>(reads:&mut Reads<'_,V>,mut at:Position,fertilized:bool,roll:u32)->Result<(),BuildError>{
    let mut state=reads.get(at)?;
    if state.key()=="minecraft:pitcher_crop" && state.property("half")==Some("upper"){
        if !fertilized {return Ok(());}
        at=step(at,Direction::Down)?;
        state=reads.get(at)?;
        if state.key()!="minecraft:pitcher_crop" || state.property("half")!=Some("lower"){return Ok(());}
    }
    let key=state.key();
    if key=="minecraft:grass_block" && fertilized {return meadow(reads,at,roll);}
    if !Catalog::growing_plant(key) || !supported(reads,at,key)? {return Ok(());}
    if sapling(key) {
        if state.property("stage")==Some("0") {
            return reads.set(at,reads.catalog.with_properties(state.id(),[("stage","1")])?);
        }
        return tree(reads,at,key,roll);
    }
    let age=state.property("age").and_then(|v|v.parse::<u8>().ok()).ok_or(BuildError::Invalid)?;
    let above=step(at,Direction::Up)?;
    if matches!(key,"minecraft:cactus"|"minecraft:sugar_cane"){
        if fertilized || !reads.bounds.contains(above) || !reads.get(above)?.is_air() {return Ok(());}
        let below=step(at,Direction::Down)?;
        if reads.get(below)?.key()==key && reads.get(step(below,Direction::Down)?)?.key()==key {return Ok(());}
        if age>=15 {
            let fresh=reads.catalog.resolve(key,&BTreeMap::new())?;
            if supported(reads,above,key)? {
                reads.set(at,fresh)?;
                reads.set(above,fresh)?;
            }
        }else{
            reads.set(at,reads.catalog.with_properties(state.id(),[("age",(age+1).to_string().as_str())])?)?;
        }
        return Ok(());
    }
    if key=="minecraft:nether_wart" && fertilized {return Ok(());}
    let crop=Crop::from_block(key);
    let limit=crop.map_or(3,Crop::mature_age);
    let stem=matches!(crop,Some(Crop::Melon | Crop::Pumpkin));
    if age>=limit && (fertilized || !stem){return Ok(());}
    let increment=if fertilized && matches!(crop,Some(Crop::Wheat|Crop::Potato|Crop::Carrot|Crop::Melon|Crop::Pumpkin)){
        2+(roll%4) as u8
    }else{1};
    let next=(age+increment).min(limit);
    if crop==Some(Crop::Torchflower) && next==limit {
        return reads.set(at,reads.catalog.resolve("minecraft:torchflower",&BTreeMap::new())?);
    }
    let replacement=reads.catalog.with_properties(state.id(),[("age",next.to_string().as_str())])?;
    if crop==Some(Crop::Pitcher) && next>=3 {
        let other=reads.get(above)?;
        if !other.is_air() && !(other.key()==key && other.property("half")==Some("upper")) {return Ok(());}
        reads.set(above,reads.catalog.with_properties(replacement,[("half","upper")])?)?;
    }
    reads.set(at,replacement)?;
    if let Some(kind @ (Crop::Melon|Crop::Pumpkin))=crop && next==limit && (fertilized || age==limit) {
        fruit(reads,at,kind,roll)?;
    }
    Ok(())
}

fn meadow<V:BlockView>(reads:&mut Reads<'_,V>,at:Position,mut roll:u32)->Result<(),BuildError>{
    for _ in 0..28 {
        roll=roll.wrapping_mul(1664525).wrapping_add(1013904223);
        let ground=Position::new(at.x+(roll%7) as i32-3,at.y,at.z+((roll>>8)%7) as i32-3);
        let above=step(ground,Direction::Up)?;
        if reads.get(ground)?.key()=="minecraft:grass_block" && reads.get(above)?.is_air() {
            let key=match (roll>>16)%12 {0=>"minecraft:poppy",1=>"minecraft:dandelion",_=>"minecraft:short_grass"};
            reads.set(above,reads.catalog.resolve(key,&BTreeMap::new())?)?;
        }
    }
    Ok(())
}

fn tree<V:BlockView>(reads:&mut Reads<'_,V>,at:Position,key:&str,roll:u32)->Result<(),BuildError>{
    let species=key.strip_suffix("_sapling").ok_or(BuildError::Invalid)?;
    let wide=matches!(species,"minecraft:dark_oak"|"minecraft:pale_oak");
    let mut root=at;
    if wide {
        let mut found=None;
        for dx in [-1,0] {
            for dz in [-1,0] {
                let mut valid=true;
                for x in 0..=1 {
                    for z in 0..=1 {
                        let pos=Position::new(at.x+dx+x,at.y,at.z+dz+z);
                        valid &= reads.get(pos)?.key()==key && supported(reads,pos,key)?;
                    }
                }
                if valid {found=Some(Position::new(at.x+dx,at.y,at.z+dz));}
            }
        }
        let Some(pos)=found else {return Ok(())};
        root=pos;
    }
    let trunk=reads.catalog.resolve(&format!("{species}_log"),&BTreeMap::new())?;
    let leaf=reads.catalog.resolve(&format!("{species}_leaves"),&BTreeMap::new())?;
    let height=match species {
        "minecraft:spruce"|"minecraft:poplar"=>7,
        "minecraft:birch"|"minecraft:jungle"=>5,
        _ if wide =>6,
        _=>4,
    }+(roll%3) as i32;
    let side=i32::from(wide);
    let mut shape=BTreeMap::new();
    for x in 0..=side {
        for z in 0..=side {
            for y in 0..height {
                shape.insert(Position::new(root.x+x,root.y+y,root.z+z),trunk);
            }
        }
    }
    let radii:&[i32]=match species{
        "minecraft:spruce"=>&[0,1,1,2,1,2],
        "minecraft:poplar"=>&[1,1,1,1,1,1],
        "minecraft:cherry"|"minecraft:acacia"=>&[1,3,2],
        _=>&[1,1,2,2],
    };
    for (dy,&radius) in radii.iter().enumerate() {
        for x in -radius..=radius+side {
            for z in -radius..=radius+side {
                let dx=(x-x.clamp(0,side)).abs();
                let dz=(z-z.clamp(0,side)).abs();
                if radius>0 && dx==radius && dz==radius {continue;}
                let pos=Position::new(root.x+x,root.y+height-dy as i32,root.z+z);
                let distance=(dx+dz+i32::from(dy==0)).clamp(1,6).to_string();
                shape.entry(pos).or_insert(reads.catalog.with_properties(leaf,[("distance",distance.as_str())])?);
            }
        }
    }
    // Validate the entire crown, including other chunks, before changing any
    // sapling. A non-air block always wins over a proposed trunk or leaf.
    for &pos in shape.keys() {
        if !reads.bounds.contains(pos) || (pos.y!=root.y && !reads.get(pos)?.is_air()) {return Ok(());}
    }
    for (pos,id) in shape { reads.set(pos,id)?; }
    Ok(())
}

pub(super) fn update_support<V:BlockView>(
    reads:&mut Reads<'_,V>, pos:Position, state:State<'_>, direction:Direction
)->Result<bool,BuildError>{
    let key=state.key();
    if matches!(key,"minecraft:attached_pumpkin_stem"|"minecraft:attached_melon_stem") && direction.horizontal()
        && state.property("facing")==Some(direction.opposite().name()) {
        let (fruit,stem)=if key=="minecraft:attached_melon_stem" {("minecraft:melon",Crop::Melon)} else {("minecraft:pumpkin",Crop::Pumpkin)};
        if reads.get(step(pos,direction.opposite())?)?.key()!=fruit {
            let next=reads.catalog.resolve(stem.block(),&BTreeMap::from([("age".to_string(),"7".to_string())]))?;
            reads.set(pos,next)?;
            return Ok(true);
        }
    }
    if key=="minecraft:pitcher_crop" {
        let upper=state.property("half")==Some("upper");
        let paired=matches!(state.property("age"),Some("3"|"4"));
        if (upper && direction==Direction::Up) || (!upper && paired && direction==Direction::Down) {
            let partner=reads.get(step(pos,direction.opposite())?)?;
            if partner.key()!=key || partner.property("half")==state.property("half") {
                reads.set(pos,reads.catalog.air())?;
                return Ok(true);
            }
        }
        if upper { return Ok(false); }
    }
    if direction==Direction::Up && (Catalog::growing_plant(key) ||
        matches!(key,"minecraft:attached_pumpkin_stem"|"minecraft:attached_melon_stem"))
        && !supported(reads,pos,key)? {
        reads.set(pos,reads.catalog.air())?;
        return Ok(true);
    }
    Ok(false)
}
